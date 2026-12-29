// zkRDF proof methods for SPARQL query answers: two ASK methods and three matches methods
// over one construction. One BBS signature covers every triple and every term of a
// credential. The holder shows chosen triples with chosen terms hidden, and the verifier
// evaluates the query over what it receives.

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

#let mprem(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#prem-" + lower(id)))[#id]
  } else [#id (#cite("ZKSPARQL-ANSWERS") #raw("<sec-premises>"))]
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
  This document specifies the zkRDF proof methods for #cite("ZKSPARQL-ANSWERS"). Two methods
  prove ASK queries. Three methods prove rows of SELECT queries and triples of CONSTRUCT
  queries. An issuer signs each statement and each of its terms as BBS messages under one
  signature. The holder discloses selected statements, replaces chosen terms by blank nodes
  and proves that hidden numbers and times satisfy the filters. The verifier evaluates the
  query over the disclosed statements. One matches method also evaluates expressions over
  disclosed terms and proves all ranges with one aggregated proof.
]

#sotd()

BBS follows Internet-Draft revision 15 #cite("BBS-SIGNATURES"). The construction awaits an
external security audit and a published composition proof. The methods in this document
supersede `urn:sparq:vcq:method:zkrdf:v2` and `urn:sparq:vcq:method:zkrdf-matches:v1`. Their IRIs
and the profile IRI `urn:sparq:vcq:zkrdf:ground-statements:v2` stay reserved.

= Introduction <sec-zkrdf-intro>

== Overview <sec-zkrdf-overview>

This section is non-normative.

The methods follow #cite("ZKRDF"), which builds on #cite("ZKRDF-SEM").

*Example 1. Licence and employment*

```sparql
PREFIX ex: <https://vocab.example/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
ASK { ?p ex:born ?d ; ex:employer <https://acme.example/> .
      FILTER (?d < "2008-12-13"^^xsd:date) }
```

The holder discloses three statements from each of two credentials.

```
_:a rdf:type cred:VerifiableCredential .
_:a cred:issuer <https://dmv.example/> .
_:b ex:born _:c .
_:e rdf:type cred:VerifiableCredential .
_:e cred:issuer <https://acme.example/> .
_:b ex:employer <https://acme.example/> .
```

The listing abbreviates labels and omits withheld rows. The label `b` joins the credentials. A range proof for label `c` and variable `d` places
the hidden birth date before 2008-12-13.

*Example 2. Matches.* With a matches method the same holder answers
`SELECT ?e { ?p ex:employer ?e ; ex:born ?d FILTER (?d < "2008-12-13"^^xsd:date) }` with one row,
`<https://acme.example/>`. The proof shows that this row is a solution over signed statements.
It leaves open whether the holder has further employers.

*Example 3. Compact matches.* With compact matches the holder can answer

```sparql
SELECT ?name ?initial { ?p ex:name ?name ; ex:born ?d
  FILTER (?d < "2008-12-13"^^xsd:date && STRSTARTS(?name, "A"))
  BIND (SUBSTR(?name, 1, 1) AS ?initial) }
```

with the row `"Alice"`, `"A"`. The birth date stays hidden behind a range key, as in Example 1. The verifier evaluates
`STRSTARTS` and `SUBSTR` on the shown name.

*Table 1. Proofs in one exchange*

#table(columns: (1.4fr,1.3fr,1fr),
  table.header([Proof],[Producer and input],[Verifier]),
  [BBS signature],[Issuer from a graph],[Holder],
  [Method proof with one signature proof per credential and any range proofs],[Holder from signatures and messages],[`Verify`],
  [Presentation proof],[Holder service around the method proof],[Verifier service (#msec("sec-alg-verify"))],
)

== Terminology <sec-zkrdf-terms>

#cite("ZKSPARQL-ANSWERS") defines the prefixes `cred:`, `vcq:`, `rdf:` and `xsd:`, and the
terms credential graph, credential root, issuer record, authorization set, view, request
digest, dataset commitment, view dataset, authenticated matches, statement, witness, plan, holder
service and in-proof hash. Step names
such as Create 8 refer to its algorithms.

A #dfn[ground term] is an IRI or a literal #cite("RDF12-CONCEPTS"). Every method except
ASK v1 refuses literals with a base direction at issuance, in queries and in proofs.
A #dfn[ground triple] has IRIs as subject and predicate and a ground term as object.
A #dfn[line] is the canonical N-Triples form of a ground triple (@sec-zkrdf-messages).
The #dfn[signed list] of a credential orders its triples (@sec-zkrdf-order), and a triple's
#dfn[index] is its zero-based position in that list.
A BBS signature covers an ordered list of scalars called #dfn[messages].
Positions 4j to 4j+3 hold the messages for the line, subject, predicate and object of the
triple at index j.

A #dfn[placeholder] is a blank node that stands for one hidden subject or object.
A #dfn[masked view] pairs the #dfn[key position] of the issuer's key in the key table
(@sec-zkrdf-suites) with one #dfn[row] per signed triple. A #dfn[withheld] row is empty. A
#dfn[filled] row holds the triple, in which placeholders may replace the subject and the object. It is #dfn[shown] if all three terms are visible and
#dfn[masked] if it contains a placeholder.

A #dfn[compared variable] occurs in a filter. A #dfn[scope] is the root of a query pattern or
one arm of a `UNION` (@sec-zkrdf-intervals). An #dfn[interval] `(kind,lo,hi)` has a kind from
Table 9 and inclusive integer bounds. A #dfn[range key] `(label,variable,scope)` claims that
the term behind a placeholder lies in the interval of that variable in that scope. A
#dfn[range proof] establishes the claim.

A #dfn[mask] is a random scalar t that hides a scalar m in a #dfn[response] `t+m*c`, where c
is the #dfn[proof challenge], a hash of all initial proof values and public inputs. A
#dfn[transcript] is the byte string that one signature proof or range proof contributes to
that hash.

== Conformance <sec-zkrdf-conformance>

All text is normative except the abstract, the status, examples, notes and sections that open
with “This section is non-normative.” The uppercase words MUST, SHOULD and MAY are
interpreted per BCP 14 (#cite("RFC2119"), #cite("RFC8174")). Each requirement has an identifier
`ZKRDF-<n>`. An implementation conforms per method in Table 2 that is not superseded, when it meets every applicable
requirement in Table 16.

The issuer component I implements Issue Credential. The prover component P and the verifier
component V both implement `Supports`, `EstablishKey`, `ResultKind` and `DecodeTrustList`. P also
implements the reading steps, `Derive`, `Order`, `GraphName`, `Commit` and `Prove`, and V also
implements `Verify`. E denotes a proof method entry, and MP denotes the bytes of a method proof.

#rid("ZKRDF-1") P MUST return an output that the algorithm allows for some permitted random
draws and choices, or fail as specified. Each returned proof MUST pass `Verify` for the given
request, entry and statement.

#rid("ZKRDF-2") V MUST return the specified output for each input and, apart from the failures that
#rref("ZKRDF-43") permits, MUST fail exactly when the algorithm fails.

#rid("ZKRDF-3") I MUST return a credential that Issue Credential allows and MUST fail exactly when
Issue Credential fails.

= Methods <sec-zkrdf-methods>

== Registry <sec-zkrdf-config>

*Table 2. Methods*

#compact[
#table(columns: (auto,1.5fr,1.1fr,1fr,0.8fr),
  table.header([Name],[Method IRI],[Queries],[Result kind],[Statement order]),
  [ASK v1],[`urn:sparq:vcq:method:zkrdf:v1`],[ASK],[Contained],[Lexical],
  [ASK v3],[`urn:sparq:vcq:method:zkrdf:v3`],[ASK],[Contained],[Keyed],
  [Ordered matches],[`urn:sparq:vcq:method:zkrdf-matches:ordered-v1`],[SELECT, CONSTRUCT],[Authenticated matches],[Keyed],
  [Typed matches],[`urn:sparq:vcq:method:zkrdf-matches:typed-v1`],[SELECT, CONSTRUCT],[Authenticated matches],[Keyed],
  [Compact matches],[`urn:sparq:vcq:method:zkrdf-matches:compact-v1`],[SELECT, CONSTRUCT],[Authenticated matches],[Keyed],
  [ASK v2],[`urn:sparq:vcq:method:zkrdf:v2`],[Superseded],[],[],
  [Interim matches],[`urn:sparq:vcq:method:zkrdf-matches:v1`],[Superseded],[],[],
)
]

The #dfn[ASK methods] are the two methods for ASK, and the #dfn[matches methods] are the three
methods for SELECT and CONSTRUCT. A rule that names no method applies to all five. Typed
matches differs from ordered matches in its constants, its comparison of query-supplied values
(@sec-zkrdf-evaluation) and its identifiers. Compact matches differs from typed matches in its
visible expressions (@sec-zkrdf-visible), its aggregated range proof (@sec-zkrdf-aggregate) and its identifiers.

*Table 3. Identifiers per method*

#compact(size: 7pt)[
#table(columns: (auto,1fr,1fr,1.2fr,1.2fr,1.2fr),
  table.header([Identifier],[ASK v1],[ASK v3],[Ordered matches],[Typed matches],[Compact matches]),
  [Suite],[`zkrdf-bbs-sha256-v1`],[`zkrdf-bbs-sha256-v2`],[`zkrdf-matches-bbs-`#dbr`sha256-ordered-v1`],[`zkrdf-matches-bbs-`#dbr`sha256-typed-v1`],[`zkrdf-matches-bbs-`#dbr`sha256-compact-v1`],
  [Profile IRI and `HEADER`, after `urn:sparq:vcq:`],[`zkrdf:ground-`#dbr`statements:v1`],[`zkrdf:ground-`#dbr`statements:v3`],[`zkrdf-matches:ground-`#dbr`statements:ordered-v1`],[`zkrdf-matches:ground-`#dbr`statements:typed-v1`],[`zkrdf-matches:ground-`#dbr`statements:compact-v1`],
  [`API`, after `BBS_BLS12381G1_`#dbr`XMD:SHA-256_`#dbr`SSWU_RO_`],[`ZKRDF_V1_`],[`ZKRDF_V2_`],[`ZKRDF_MATCHES_`#dbr`ORDERED_V1_`],[`ZKRDF_MATCHES_`#dbr`TYPED_V1_`],[`ZKRDF_MATCHES_`#dbr`COMPACT_V1_`],
  [Challenge tag, after `SPARQ_ZKRDF_`],[`COMPOSITE_V1_`],[`COMPOSITE_V2_`],[`MATCHES_`#dbr`ORDERED_V1_`],[`MATCHES_`#dbr`TYPED_V1_`],[`MATCHES_`#dbr`COMPACT_V1_`],
  [`profile` in the binding digest],[absent],[`AskV3`],[`Matches`],[`TypedMatches`],[`CompactMatches`],
  [Result kind string],[`contained`],[`contained`],[`authenticated`#dbr`Matches`],[`authenticated`#dbr`Matches`],[`authenticated`#dbr`Matches`],
  [Fixed `mode` token (not the signature mode)],[`disclosed`],[`disclosed`],[`disclosed`],[`hidden`],[`hidden`],
)
]

The suite of ASK v3 has version 2. The method `zkrdf:v2` is superseded.

Every suite uses BLS12-381 with the groups, pairing and encodings of the ciphersuite
BLS12-381-SHA-256 #cite("BBS-SIGNATURES"), and SHA-256. The suite string names no Data
Integrity cryptosuite, so requests omit it from `cryptosuite` (#mreq("VCQ-REQ-12")). Each
method accepts only credentials of its own profile. Each method uses SHA-256 as its only
in-proof hash, for the dataset commitment and the binding digest (#mreq("VCQ-HASH-1")).

#rid("ZKRDF-33") P and V MUST compute both digests with SHA-256.

#rid("ZKRDF-30") `Supports` MUST refuse a suite string that Table 3 does not list for the method.

== Declaration <sec-zkrdf-declaration>

*Table 4. Method declaration under #mreq("VCQ-MTH-5")*

#compact[
#table(columns: (auto,3.4fr,1.2fr),
  table.header([Item],[Value for each method],[Section]),
  [1],[Method IRI from Table 2. The proof combines BBS signature proofs and range proofs.],[@sec-zkrdf-prove],
  [2],[Anyone with the stored request, statement and proof can verify.],[@sec-zkrdf-verify],
  [3],[SPARQL 1.2 fragment of Table 8, with exclusions R1 to R4. The matches methods establish Definition 4a of #cite("ZKSPARQL-ANSWERS") for every query that `Supports` admits.],[@sec-zkrdf-queries],
  [4],[Table 2 in hidden mode],[@sec-zkrdf-results],
  [5],[Premises in @sec-zkrdf-assumptions. Setup is transparent.],[@sec-zkrdf-security],
  [6],[The verifier evaluates the query on the masked views.],[@sec-zkrdf-learns, @sec-zkrdf-correlation],
  [7],[Table 7. Credentials are RDF without contexts. The signature proof is the issuance link.],[@sec-zkrdf-compat, @sec-zkrdf-link],
  [8],[Holder's order, graph names `g0`, `g1`, …, one view per issuer, `view` coverage],[@sec-zkrdf-dataset],
  [9],[Listed keys only, without credential checks or trust lists],[@sec-zkrdf-supports],
  [10],[Empty key, parameters in Table 5, limits in Table 6],[@sec-zkrdf-entry],
  [11],[The result is the output of Answer View.],[@sec-zkrdf-evaluation],
  [12],[Binding digest, dataset commitment, result, then range keys],[@sec-zkrdf-challenge],
  [13],[SHA-256 of the masked views, unsalted],[@sec-zkrdf-commit],
  [14],[JSON of Table 11, at most `maxPresentationBytes` bytes],[@sec-zkrdf-proof],
  [15],[The producer knew the signatures and messages after the request was made. Its identity as holder remains open.],[@sec-zkrdf-binding],
  [16],[Assumed at every step],[@sec-zkrdf-soundness],
  [17],[Table 6 and #rref("ZKRDF-43")],[@sec-zkrdf-limits],
)
]

== Proof method entry <sec-zkrdf-entry>

#rid("ZKRDF-9") The entry's `verificationKey` MUST encode the empty byte string as `u`
(#mreq("VCQ-DOC-8")).

#rid("ZKRDF-10") The entry's `parameters` MUST be a JSON object with exactly the members and values
in Table 5.

*Table 5. Parameters*

#table(columns: (auto,1.6fr,1.4fr),
  table.header([Member],[Value],[Meaning]),
  [`disclosure`],[`"maskedStatements"`],[Masked views are sent.],
  [`mode`],[`mode` token from Table 3],[Fixed per method],
  [`parameters`],[`{}`],[Reserved],
  [`profile`],[`"positiveDisclosed"`],[Query fragment],
  [`resultKind`],[Result kind string from Table 3],[@sec-zkrdf-results],
  [`suite`],[Suite string from Table 3],[Suite of every credential],
)

The signature mode of all methods is `vcq:hidden` (#msec("sec-modes")).

== Issuer policy and key table <sec-zkrdf-suites>

#rid("ZKRDF-7") A public key MUST be a non-identity element of G2 in the 96-byte compressed encoding of
#cite("BBS-SIGNATURES"). Its Multikey encoding #cite("CID") is `z` followed by
`base58-btc(0xeb 0x01 ‖ key bytes)`.

#rid("ZKRDF-8") P and V MUST build the #dfn[key table] from the resolved policy
(#msec("sec-alg-policy")). It has one #dfn[key record] (issuer IRI, verification method IRI,
public key) for each authorization entry that lists the method's profile IRI. Records are
sorted by verification method IRI in ascending code point order.

#rid("ZKRDF-28") `Supports` MUST fail if the key table is empty, contains the same public key twice or
contains a key that violates #rref("ZKRDF-7").

#rid("ZKRDF-36") `Supports`, `Prove` and `Verify` MUST fail if an `issuer` or verification method `id`
in the policy differs from its absolute IRI after RDF conversion.

== Limits <sec-zkrdf-limits-table>

*Table 6. Limits fixed by the method versions*

N denotes the request's `maxResultSize`.

#table(columns: (auto,2.4fr,1.7fr,1.3fr),
  table.header([Row],[Quantity],[Limit],[Tested by]),
  [1],[Statements per credential and rows per masked view],[1–256],[Issue Credential, reading steps, Parse],
  [2],[Masked views per proof],[1–4],[Parse, `Prove`],
  [3],[Pair comparisons between solutions with equal projections],[N(N−1)/2],[Check Multiplicity],
  [4],[Received length of MP and length of its canonical encoding, in bytes],[`maxPresentationBytes`],[Parse, `Prove`],
  [5],[SELECT rows or CONSTRUCT triples],[N],[Build Answer],
  [6],[Positions W of the aggregated range proof in compact matches],[2^15],[Prove Ranges, Verify Ranges],
  [7],[Work of the visible expressions of a query in compact matches (@sec-zkrdf-visible)],[2^16],[`Supports`],
)

#rid("ZKRDF-11") Each component in Table 6 MUST test the limit and MUST fail when the quantity exceeds
it.

The #dfn[evaluation size] of a query on the masked views is the size of its pattern in this table. It bounds the number
of solutions at every point of an evaluation, whatever the join order.

#table(columns: (auto,1fr),
  table.header([Pattern],[Size]),
  [BGP],[Product over its triple patterns of the number of distinct filled triples that agree with the IRIs and literals of the
    triple pattern, where 0 counts as 1],
  [`Join`, `LeftJoin`],[Product of the sizes of the operands],
  [`Union`],[Sum of the sizes of the arms],
  [`Filter`, `Extend`],[Size of the operand],
  [`Values`],[Number of rows, where 0 counts as 1],
)

#rid("ZKRDF-43") V MAY stop Evaluate View with `RESOURCE_LIMIT_ERROR` when the evaluation size exceeds
100,000. For a query of compact matches with visible expressions of work w, V MAY also stop with this error in these cases.
- The evaluation size exceeds `floor(2^27/(w*max(L,128)))`, or the integer square root of this bound if the condition of a
  `LeftJoin` contains a visible expression. L is the greatest UTF-8 length of the term form, or of `_:` and the label, of a term
  that a filled triple has at the position of a variable that a visible expression reads, in a triple pattern whose IRIs, literals and repeated variables the triple agrees with.
- An integer operand or result of arithmetic or of a function, or the result of a cast to `xsd:integer`, leaves −2^63…2^63−1, or the
  digits of a decimal operand or result, read as one integer without the point, leave −2^127…2^127−1.
V MUST complete Evaluate View in every other case, except at a limit of the implementation on working memory or on the nesting depth of the algebra, which its implementation report states.
A limit that depends on the query alone MAY also make `Supports` fail with this error.

#rid("ZKRDF-44") P SHOULD output only proofs whose masked views have an evaluation size of at most 100,000 and, in compact matches, meet none of the cases of #rref("ZKRDF-43").

== Compatibility <sec-zkrdf-compat>

*Table 7. Compatibility under #mreq("VCQ-MTH-8")*

#table(columns: (1fr,1fr,auto,auto),
  table.header([Profile],[Identifier],[Policy],[Mode]),
  [Table 3 profile IRI],[Suite of the same method],[Listed keys],[Hidden],
)

The methods support no row of #msec("sec-profile-registry").

= Queries and results <sec-zkrdf-queries>

== Query forms <sec-zkrdf-forms>

#rid("ZKRDF-4") `Supports` MUST return ok only for queries that Table 8 permits for the method and for
which Compute Intervals succeeds.

*Table 8. Supported SPARQL 1.2 constructs #cite("SPARQL12-QUERY")*

#compact[
#table(columns: (auto,1.2fr,2.4fr),
  table.header([Construct],[ASK methods],[Matches methods]),
  [Form],[`ASK` with an empty `SolutionModifier` (#mreq("VCQ-ANS-2"))],[`SELECT` with variables, `*` or `(c AS ?v)`, optionally `DISTINCT`. Compact matches also admits `(e AS ?v)` without `GROUP BY`. `CONSTRUCT` with a nonempty template.],
  [Pattern P],[`P ::= BGP | Filter(e,P)`],[`P ::= BGP | Join(P,P) | Union(P,P) | LeftJoin(P,P,e) | Filter(e,P) | Extend(P,v,c) | Values`. In compact matches c may be a visible expression.],
  [Terms in triple patterns],[IRIs, literals, variables],[The same and query blank nodes],
  [Property paths],[Inverse `^`],[Sequence `/` and inverse `^`],
  [`Group`],[None],[SELECT only, without aggregates, with variables that include every projected variable],
  [`LIMIT`, `OFFSET`],[None],[`LIMIT` ℓ with ℓ ≥ 1, optionally with `OFFSET 0`. `OFFSET` requires `LIMIT`.],
  [Filter e],[Conjunction with `&&` of comparisons],[The same. Compact matches also admits visible expressions (@sec-zkrdf-visible).],
  [Comparison],[`<`, `<=`, `=`, `>=` or `>` between a variable and a constant, in either order],[The same],
)
]

Table 8 applies to the SPARQL algebra expression of the query after two simplifications. A join
with the empty pattern becomes its other operand. A join of two basic graph patterns becomes
one basic graph pattern. P is this expression without its outermost `Slice`, `Distinct`, `Project`
and `Group`, and c is an IRI or a literal. In the matches methods a `HAVING` without grouping or aggregates is thus a `Filter`, and `(c AS ?v)` in the SELECT clause an `Extend`. With `GROUP BY (?s AS ?z)` the grouping variable is ?s, and a query that projects ?z is refused. A grouping key `(e AS ?z)` or `(e)` with an expression e other than a variable adds an `Extend` of ?z or a new variable
to P. `VALUES` may contain `UNDEF`.

A supported query also meets three conditions. Its pattern contains at least one triple pattern.
Every projected or grouping variable is in scope. Each comparison uses a variable that is
#dfn[certainly bound] by the pattern to which its filter applies.

Each query blank node and each intermediate node of a path becomes a #dfn[fresh variable] outside
the projection. `SELECT *` and `CONSTRUCT` project the named in-scope variables of the pattern
in ascending code point order. A CONSTRUCT template contains IRIs, literals, variables and
blank nodes.

These rules determine which variables a pattern certainly binds. The condition of a `LeftJoin` applies to the join
of both operands.

- BGP binds its variables, and `Values` binds each variable whose column lacks `UNDEF`.
- `Join` and `LeftJoin` bind what either operand binds, because Evaluate View drops solutions with an unmatched `OPTIONAL`
  part. `Union` binds what both arms bind.
- `Extend` adds its variable, and `Filter` binds what its operand binds.

The triples of a query pattern or template have an #dfn[expansion order]. A subject s with property list PL
contributes Nested(s), then Block(s,PL).

- Block(s,PL) is Nested(o) for each object o of PL in text order, then the triples of s with each predicate and object of
  PL in text order.
- Nested(`[PL]`) is Block(b,PL) with a new blank node b.
- Nested(`(e_1 … e_n)`) has, for i from n down to 1, the triples `c_i rdf:first e_i` and `c_i rdf:rest c_(i+1)`, then Nested(`e_i`).
  Each `c_i` is a new blank node, and `c_(n+1)` is `rdf:nil`.
- Nested is empty for any other term. In the triples that contain them, b stands for `[PL]` and `c_1` for the collection.
- `s p/q o` becomes the triples of `s p m`, then those of `m q o`, with a new node m. `s ^p o` becomes those of `o p s`.

== Comparable terms <sec-zkrdf-numeric>

A #dfn[comparable literal] matches one row of Table 9, which gives its #dfn[kind], its integer
#dfn[value] x and its signed message. Let `n(x)=x+2^63+1`, and let r be the order of the BBS groups.

*Table 9. Comparable literals*

#compact[
#table(columns: (auto,2.6fr,1.5fr,auto,1.1fr),
  table.header([Kind],[Datatype and lexical form],[Value x],[Methods],[Message]),
  [integer],[`xsd:integer` #cite("XMLSCHEMA11-2"), canonical, in −2^63…2^63−1],[The integer],[All],[`n(x)`],
  [integer],[`xsd:unsignedInt`, canonical],[The integer],[Matches],[`(2*n(x)+1)/2` modulo r],
  [date],[`xsd:date`, `YYYY-MM-DD` without time zone, years 0001–9999],[Days since 1970-01-01],[All],[`2^64+n(x)`],
  [dateTime],[`xsd:dateTime` or `xsd:dateTimeStamp`, `YYYY-MM-DDThh:mm:ss` with hours 00–23 and a time zone, years 0001–9999],[`4096*s+tag`],[Matches],[`2^65+n(x)`],
)
]

For a timestamp, s is the number of seconds from 1970-01-01T00:00:00Z to its instant.
For the zone `Z` or a nonzero offset, `tag` is the offset in minutes plus 840. For `+00:00` it is 1681 and for
`-00:00` it is 1682. For `xsd:dateTimeStamp`, `tag` increases by 2048. Distinct
literals thereby have distinct values, and all literals of one instant lie in one block of 4096
values.

Integers compare numerically, dates by day count and timestamps by instant. The matches methods
declare both extensions that #mreq("VCQ-ANS-7") permits, the comparison of `xsd:dateTimeStamp` literals and
`xsd:date` casts of constants.

*Table 10. Filter constants*

#compact[
#table(columns: (auto,2.6fr,1.5fr),
  table.header([Methods],[Constant],[Kind and value]),
  [Matches],[Comparable literal],[Table 9],
  [Matches],[Literal of `xsd:integer`, `xsd:int`, `xsd:short`, `xsd:byte`, `xsd:nonNegativeInteger`, `xsd:positiveInteger`, `xsd:unsignedInt`, `xsd:unsignedShort` or `xsd:unsignedByte` with an optional sign and decimal digits, within its datatype and −2^63…2^63−1],[integer, its number],
  [Matches, ASK v3],[`+` or `-` applied to an `xsd:integer` literal that consists of decimal digits, with a result within −2^63…2^63−1],[integer, the signed number],
  [Matches],[`xsd:integer(l)`, `xsd:date(l)` or `xsd:dateTime(l)` for an `xsd:string` literal l],[As the literal with that lexical form and datatype],
  [Typed, compact],[`xsd:dateTime` or `xsd:dateTimeStamp` literal with a time zone, no fractional part in its seconds and a year in 0001–9999, including `24:00:00`],[dateTime, `4096*s`],
  [Typed, compact],[`xsd:integer(l)` for an integer constant literal l, or `xsd:dateTime(l)` for a timestamp literal l],[As l],
)
]

Both ASK methods also take the `xsd:integer` and `xsd:date` literals of Table 9 as constants. ASK v1 takes no other
constant. It therefore admits the literal `-3` and refuses the signed expression `- 3`, which ASK v3 admits.

== Scopes and intervals <sec-zkrdf-intervals>

Scope 0 is the root. A traversal of the algebra visits the operands of each operator from left
to right. At each `Union` it assigns the next integer from 1 to the left arm, traverses that arm, then
does the same for the right arm. `{A} UNION {B} UNION {C}` is `Union(Union(A,B),C)`. Each
triple pattern, comparison, `Extend` and `Values` belongs to the innermost scope that contains
it.

*Compute Intervals* returns a map from (scope, variable) to intervals.

+ For each comparison take its scope, variable v and constant of kind K and value x. If v is on the
  right, swap the operands and mirror the operator.
+ Set `first=last=x`. For kind dateTime set `first=4096*floor(x/4096)` and `last=first+4095`.
+ If the map has no entry for the scope and v, add `(K,−2^63,2^63−1)`. Otherwise require the
  entry's kind to equal K.
+ Raise `lo` to `first` for `=` and `>=`, and to `last+1` for `>`. Lower `hi` to `last` for `=` and `<=`,
  and to `first−1` for `<`. An existing tighter bound remains.
+ Fail if `lo>hi` or if a bound leaves −2^63…2^63−1.

== Visible expressions <sec-zkrdf-visible>

This section applies to compact matches. An #dfn[answer variable] is a projected variable of a SELECT query or a variable in
the template of a CONSTRUCT query. A variable v is #dfn[readable] at a pattern P if P certainly binds v and either v is an answer
variable or P still certainly binds v when every BGP is taken to bind nothing.

*Admit* takes an expression, the pattern to which it applies and a set R of the requirements in Table 8a. It returns the variables
that the expression reads, each with a set of requirements.

+ For a variable, fail unless it is readable at the pattern. Return it with R.
+ For an IRI or a literal, fail unless it meets every member of R. Return the empty set.
+ For any other expression, fail unless a row of Table 8b lists it and its condition holds. Return the union of the results of Admit for the
  arguments, each with the requirements in that row.

*Table 8a. Requirements on a term*

#compact[
#table(columns: (auto,1fr),
  table.header([Name],[Condition]),
  [V],[An IRI, or a well-typed literal with a datatype that #mreq("VCQ-ANS-7") recognizes],
  [C],[As V, or a well-typed `xsd:dateTimeStamp` literal],
  [U],[No language tag],
  [X],[No literal of datatype `xsd:float` or `xsd:double`],
  [A],[The term form has only ASCII characters.],
  [L],[No literal that contains U+000D],
  [S],[Every term meets it.],
)
]

*Table 8b. Forms and functions of visible expressions.* R is the set for the result. The notation R∩{…} gives the members
of R that an argument inherits.

#compact[
#table(columns: (1.9fr,1.3fr,1.7fr),
  table.header([Expression],[Requirements on arguments],[Condition]),
  [`&&`, `||`, `!`],[V],[],
  [`=`, `!=`],[C],[],
  [`<`, `<=`, `>`, `>=`],[C, U],[],
  [`IN`, `NOT IN`],[V],[The list is nonempty.],
  [`sameTerm`],[S],[],
  [`+`, `-`, `*`, unary `+` and `-`, `ABS`, `CEIL`, `FLOOR`, `ROUND`],[V, R∩{X}],[S∉R],
  [`IF(e,f,g)`],[e: V; f, g: R],[],
  [`STR`, `LANG`, `DATATYPE`],[S, R∩{A,L}],[],
  [`isIRI`, `isURI`, `isLiteral`, `isNumeric`],[None],[],
  [`STRLEN`, `CONTAINS`, `STRSTARTS`, `STRENDS`, `ENCODE_FOR_URI`, `MD5`, `SHA1`, `SHA256`, `SHA384`, `SHA512`],[V],[],
  [`CONCAT`],[V, R∩{U,A,L}],[],
  [`STRBEFORE`, `STRAFTER`, `SUBSTR`],[First: V, R∩{U,A,L}; others: V],[],
  [`UCASE`, `LCASE`],[V, A, R∩{U,L}],[],
  [`LANGMATCHES(LANG(e),l)`],[e: S],[l is a nonempty `xsd:string` literal.],
  [`REGEX(e,p)`],[e: V, and L if p contains the character `.`],[p is an `xsd:string` literal whose lexical form the grammar below derives from `pattern`.],
  [`REPLACE(e,p,l)`],[e: V, R∩{U,A,L}],[p and l are `xsd:string` literals. p is a nonempty sequence of `char`. l contains neither `$` nor `\` and meets R∩{A,L}.],
  [`YEAR`, `MONTH`, `DAY`, `HOURS`, `MINUTES`],[V],[],
  [`SECONDS`],[V],[S∉R],
  [Casts `xsd:boolean`, `xsd:integer`],[V],[],
  [Casts `xsd:date`, `xsd:dateTime`],[V],[S∉R],
  [Cast `xsd:decimal`],[V, X],[S∉R],
  [Cast `xsd:float`],[V, X],[S∉R, X∉R],
  [Cast `xsd:double`],[V, X],[S∉R, X∉R],
)
]

In this grammar `special` is one of the fourteen characters `\ . * + ? ( ) [ ] { } | ^ $`, `char` is any other character, and `plain` is any
character except `\ [ ] ^ - & ~`. The first character of a `span` has at most the code point of the second.

```
pattern ::= branch ( "|" branch )*
branch  ::= ( "^" | "$" | item ( "*" | "+" | "?" )? )*
item    ::= char | "\" special | "." | "(" pattern ")"
          | "[" "^"? ( plain | span )+ "]"
span    ::= plain "-" plain
```

`Supports` classifies the conjuncts of each filter and the expression of each `Extend` as follows.

- A conjunct for which Admit succeeds with R={V} is a visible expression. Every other conjunct has to be a comparison of Table 8 and is a
  #dfn[range comparison].
- An `Extend` of an IRI or a literal binds this constant. Every other expression of an `Extend` is a visible expression. Admit has to succeed for it with
  R={S} or with R={}. If only the second succeeds, the `Extend` is #dfn[numeric].
- A query with a visible expression has no `HAVING` clause.

A query IRI, or a query literal, whose IRI or lexical form has n bytes has the #dfn[size] `1+floor(n/128)`. A variable has the greatest
size of its values from `Values` cells, taking a term form of n bytes as above and `UNDEF` as 1, and from `Extend` expressions, or 1 if
there is none. `IF` has the greater size of its branches. `STR`, `LANG`, `DATATYPE`, `UCASE`, `LCASE`, `STRBEFORE`, `STRAFTER` and
`SUBSTR` have the size of their first argument, `CONCAT` 1 plus the sum of the sizes of its arguments, `ENCODE_FOR_URI(e)` three times
the size of e, and `REPLACE(e,p,l)` the size of e times the larger of 1 and the byte length of l. Every other expression has size 1. The
#dfn[work] of a query is the sum of the sizes of its visible expressions and all their subexpressions, except the literals p and l of
`REGEX`, `REPLACE` and `LANGMATCHES`, plus for each `REGEX(e,p)` the size of e times the byte length of p. Here `a != b` stands for `!(a = b)` and `NOT IN` for the negation of `IN`.

Compute Intervals and range keys take only range comparisons. In the other sections a compared variable of compact matches is the
variable of a range comparison.

Evaluate View step 1 evaluates each visible expression where it occurs, by Definition 2 of #cite("ZKSPARQL-ANSWERS") and with the
extension of #mreq("VCQ-ANS-7") that compares `xsd:dateTimeStamp` as `xsd:dateTime`. A placeholder is a blank node there. Language tags
of query constants are lowercased first. A cast to `xsd:boolean` or `xsd:integer` returns the canonical lexical form #cite("XMLSCHEMA11-2")
of its value, after leading and trailing white space is removed from an `xsd:string` argument. E1 and E2 raise errors.

- *E1.* `=`, `!=`, `IN` or `NOT IN` compares two literals that belong to two different groups. The groups are the numeric datatypes that
  #mreq("VCQ-ANS-7") recognizes, `xsd:string`, `xsd:boolean`, and the times `xsd:dateTime`, `xsd:dateTimeStamp` and `xsd:date`. A literal
  of `rdf:langString` belongs to no group, so E1 never applies to it.
- *E2.* A comparison operator, `IN` or `NOT IN` compares two values of `xsd:dateTime` or two of `xsd:date`, one with and one without a time
  zone, whose instants differ by at most 14 hours when the one without is read in time zone `Z`. The instant of an `xsd:date` is its start,
  and an `xsd:dateTimeStamp` counts as `xsd:dateTime`.

A filter keeps a solution when the effective boolean value #cite("SPARQL12-QUERY") of each of its visible expressions is true, and an error counts
as false. The effective boolean value of an `rdf:langString` literal is an error. After this evaluation V removes each solution that meets one of these conditions in an active scope.

- *F1.* A variable that a visible expression reads is bound to a placeholder, or its term violates a requirement that Admit returned for it.
- *F2.* The expression of an `Extend` raises an error, or a numeric `Extend` has a value other than a canonical `xsd:integer` in −2^63…2^63−1.
- *F3.* The query is a CONSTRUCT, a visible expression reads a variable that is readable only as an answer variable, and
  Build Answer step 4 omits every template triple with this variable for the solution.

== Result kinds <sec-zkrdf-results>

An accepted ASK proves the contained result `true`. An accepted SELECT or CONSTRUCT result consists of authenticated
matches of the query (Definition 4a of #msec("sec-answers")). In both cases the view dataset holds, for each credential,
the filled triples of its view with each placeholder replaced by the term for which its label stands in all views (#rref("ZKRDF-13")).
Every returned row or triple therefore follows from signed statements, with at least the returned multiplicity.

#rid("ZKRDF-5") `ResultKind(hidden)` MUST return the result kind in Table 2.

#rid("ZKRDF-31") At Create 8 the holder service MUST choose the result that Answer View
(@sec-zkrdf-evaluation) gives for the masked views and range keys of the derived credentials, and
MUST raise `BOUND_EXCEEDED_ERROR` if
Answer View fails at row 5 of Table 6 and `RESULT_NOT_PROVABLE_ERROR` if it fails otherwise.

Four cases exclude a solution of Q from every proof.

- *R1.* A compared variable is bound to a literal outside Table 9 for the method, such as
  `"4.2"^^xsd:decimal` for `?v > 3`. For typed and compact matches the literal has to lie outside Table 10 if the variable occurs in no
  triple pattern of an active scope (@sec-zkrdf-evaluate).
- *R2.* The solution depends on an `OPTIONAL` part without a match, leaves a projected or grouping
  variable unbound, needs two credentials of one issuer, needs more than four credentials, or needs more pair comparisons than row 3 of Table 6 allows.
- *R3.* The active scopes of the solution contain no triple pattern, as in a `UNION` arm that consists of `VALUES`.
- *R4.* For compact matches, Definition 2 of #cite("ZKSPARQL-ANSWERS") keeps the solution but Evaluate View removes it, because E1 or E2 makes a visible expression an
  error, because a term that a visible expression reads violates a requirement of Admit (F1), or because of F2 or F3 (@sec-zkrdf-visible).

Under #mreq("VCQ-ANS-6") two credentials of one issuer and more than four credentials are credential exclusions, assigned
to Create 6 and Create 12. The other cases are evaluation exclusions with the scope “query cases”. R3 depends on the query
alone.

= Issuance profiles <sec-zkrdf-profile>

Each method has one issuance profile, identified by the profile IRI in Table 3. The profiles
share the steps below and differ in their Table 3 identifiers, the encoding rows of Table 9,
base directions and the statement order.

*Profile registry entry (#mreq("VCQ-ISS-2"))*

#table(columns: (auto,1fr),
  table.header([Item],[Value]),
  [Mechanism],[One BBS signature over graph messages],
  [Identifier],[Suite string],
  [Signs],[RDF],
  [Coverage],[`whole` for the base form, `view` for the view form],
  [Signature mode],[Hidden],
)

#rid("ZKRDF-15") I MUST sign only a graph of 1–256 ground triples that passes Convert Payload 4–6
(#msec("sec-conversion")) with `whole` coverage and contains exactly one triple with predicate
`cred:issuer`. Under ASK v1, Convert Payload 4 always admits base directions. For the ASK methods
every `xsd:integer` and `xsd:date` literal MUST satisfy Table 9.

#rid("ZKRDF-37") The issuer SHOULD use the same number of statements for all its credentials whose
roots have the same types.

#rid("ZKRDF-29") With a key that it publishes for a profile, the issuer MUST sign under that
profile's `API` and `HEADER` only message lists computed by Issue Credential.

== Lines and messages <sec-zkrdf-messages>

The #dfn[term form] is canonical N-Triples #cite("RDF12-N-TRIPLES"), with IRIs unescaped, language
tags in lowercase and no datatype for `xsd:string`. A line is the subject, predicate and object
forms, each followed by one space, then `.` and a line feed (U+000A). Strings are encoded in
UTF-8. Let `f(u)=hash_to_scalar(u, API ‖ "MAP_MSG_TO_SCALAR_AS_HASH_")`.

*Term Message* takes a ground term.

+ Return the Table 9 message if the term is a comparable literal for the method.
+ For an ASK method, fail if the term is an `xsd:integer` or `xsd:date` literal.
+ Return `f(term form)`.

*Messages* takes a signed list. For the triple at each index j it returns `f(line)` at position
4j and the Term Messages of subject, predicate and object at positions 4j+1 to 4j+3.

== Statement order <sec-zkrdf-order>

#rid("ZKRDF-38") I MUST list each triple of the graph once, in ascending bytewise order of the sort key in this
table. SK is the issuer's secret key as 32 big-endian bytes.

#table(columns: (auto,1fr),
  table.header([Order],[Sort key of a triple]),
  [Lexical],[The line],
  [Keyed],[`HMAC-SHA-256(K, "SPARQ_ZKRDF_LINE_ORDER_" ‖ line)` with \ `K=HMAC-SHA-256(SK, "SPARQ_ZKRDF_LINE_ORDER_KEY_" ‖ HEADER)`],
)

HMAC is defined in #cite("RFC2104"), with the key as first argument. A holder cannot check the keyed order.

== Signature parameters <sec-zkrdf-bbs>

#rid("ZKRDF-16") For a public key PK and L messages `msgs`, I, P and V MUST use these parameters.

- `generators=(Q_1,H_1,…,H_L)=create_generators(L+1,API)`. The message at position i uses
  `H_(i+1)`.
- `dom=calculate_domain(ser(PK),generators,HEADER,API)`.
- `B(msgs)=P1+Q_1*dom+Σ H_(i+1)*msgs[i]`.
- A point A and a scalar e form a #dfn[valid signature] on `msgs` under PK exactly when A and
  `B(msgs)−A*e` are non-identity and `pair(A,PK)=pair(B(msgs)−A*e,BP2)`.

== Issue Credential <sec-zkrdf-issue>

Issue Credential takes a method, a secret key SK in 1…r−1, the IRI `verificationMethod` at which
the issuer publishes `PK=BP2*SK`, and a graph.

+ Fail if the graph violates #rref("ZKRDF-15").
+ Order the graph (#rref("ZKRDF-38")) and compute `msgs` by Messages.
+ Compute (A,e) by `CoreSign(SK,ser(PK),generators,HEADER,msgs,API)`. Fail if `e=0`, `SK+e=0` or A is
  the identity.
+ Return the signed list, `verificationMethod` and (A,e).

== Reading credentials <sec-zkrdf-profile-steps>

A credential in storage or transit is a JSON object in one of two forms.

- The #dfn[base form] has three string members. `triples` concatenates the lines of the signed
  list. `verificationMethod` is an absolute IRI. `signature` is `ser(A) ‖ ser(e)` in the
  multibase encoding of #mreq("VCQ-DOC-8").
- The #dfn[view form] is the secured view. It has the members `base` (a base form), `maskedView` (a masked view
  of Table 11) and `rangeKeys` (an array of the range key objects of Table 11).

The #dfn[root rows] are the rows for the triples `rdf:type cred:VerifiableCredential` and `cred:issuer` of
the credential root. A masked view is #dfn[well formed] for a base form when these conditions
hold.

- Rows correspond one to one to signed indices, in order.
- Each filled row equals the triple at its index after placeholders replace some subjects and
  objects.
- Both root rows are filled with visible objects, and their subjects are equal.
- The object of every filled row with predicate `rdf:type` is visible.

#rid("ZKRDF-17") P MUST apply these steps in Obtain Credential Graph (#msec("sec-issuance-model")).
Failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

*Base steps*

+ Require exactly the members of the base form. Split `triples` after each line feed and require 1–256
  distinct lines, each the line of a ground triple. For ASK v1 require strictly ascending
  code point order. Decode `signature` to a point A and a scalar e in 1…r−1.
+ Let PK be the key that `keyFor` gives for `verificationMethod`. Require PK to satisfy
  #rref("ZKRDF-7") and (A,e) to be a valid signature on the output of Messages.
+ Require exactly one triple with predicate `cred:issuer`. Return the triples as default-graph quads with `verificationMethod`, PK, the profile IRI, the
  suite string as `identifier`, and coverage `whole`.

*View steps*

+ Require exactly the members of the view form. Run the base steps on `base` and Convert Payload
  4–6 on all its quads.
+ Require `maskedView` to be well formed, and every label in `rangeKeys` to occur in it.
+ Return the original triples of the filled rows with the other output of the base steps and
  coverage `view`.

#rid("ZKRDF-35") P MUST provide *Verify Credential* as the verification algorithm of the profile
(#cite("VC-DATA-MODEL-2.0") §5.13). It takes a media type, the bytes of either form and `keyFor`. For
`application/json` and a successful Obtain Credential Graph it returns `verified=true` and the
`verifiedDocument` object with the sole member `triples`, the lines of the returned graph in
ascending order. Otherwise it returns `verified=false`, an empty object and
`CREDENTIAL_NOT_ADMITTED_ERROR`. The returned media type is `application/json` in both cases.

= Proof representation <sec-zkrdf-proof>

#dfn[`json(v)`] is the UTF-8 encoding of a JSON text #cite("RFC8259") with members in the order given here, no
white space between tokens, strings in the form of #cite("RFC8785") and integers in decimal without
leading zeros. A point or scalar x is the string `hex(ser(x))` in lowercase hexadecimal.

#rid("ZKRDF-12") P MUST encode MP as `json(v)` for an object v with the members of Table 11. For every method except ASK
v1, P MUST left-pad each integer in `request_digest` and `input_commitment` with spaces to three
characters. V MUST accept any JSON text with the same members in any order and with any white
space, and MUST refuse unknown, missing or repeated members. V MUST accept the hexadecimal digits of points and scalars in either
case, except in compact matches, where it MUST refuse uppercase digits. `proofValue` carries MP
(#mreq("VCQ-DOC-8")).

*Table 11. Members of a method proof, in order*

#compact[
#table(columns: (auto,1fr),
  table.header([Member],[Value]),
  [`request_digest`],[Binding digest as an array of 32 integers in 0…255],
  [`input_commitment`],[Dataset commitment in the same representation],
  [`view`],[Array of masked views in credential order. Each is an object with `issuer` (key position) and `statements` (array of rows). A withheld row is `null`. A filled row is an array of three Table 12 objects for subject, predicate and object.],
  [`result_kind`],[Result kind string of Table 3],
  [`result`],[`{"Ask":true}`, or \ `{"Select":{"variables":[…],"rows":[[…],…]}}` with variable names and Table 12 terms, or \ `{"Construct":{"nquads":"…"}}` with concatenated lines],
  [`signatures`],[Array with one object per masked view in order. Members are the points `a`, `b`, `d`, the scalars `e`, `r1`, `r3` and `hidden`, the array of responses in ascending order of hidden position.],
  [`ranges`],[Array of pairs `[key,[lower,upper]]`. A key is `{"node":{"value":label},"variable":name}` with a third member `scope` exactly when the scope differs from 0. Each side has `bits` and the scalar `response`. `bits` lists digits from the least significant, each with the point `commitment`, the scalar `c0` and the two-scalar array `z`. Compact matches requires `[]`.],
  [`range_proof`],[Table 14b. This member is present exactly in compact matches with at least one range key.],
  [`challenge`],[Proof challenge],
)
]

Variable names omit the leading `?` or `$`.

*Table 12. Term objects*

#compact[
#table(columns: (auto,1fr),
  table.header([Term],[Members in order, all strings]),
  [IRI],[`type="uri"`, `value`],
  [Placeholder],[`type="bnode"`, `value` with the label without `_:`],
  [Language-tagged literal],[`type="literal"`, `value`, `language` in lowercase, for a base direction also `direction`, `ltr` or `rtl`],
  [Other literal],[`type="literal"`, `value`, `datatype` exactly when it differs from `xsd:string`],
)
]

#rid("ZKRDF-13") A label MUST be a valid N-Triples blank node label. Within a method proof each label
MUST stand for one term, and one term may have several labels. For each new proof P MUST draw every label from 128 fresh
uniform random bits, written as 32 lowercase hexadecimal digits.

= Algorithms <sec-zkrdf-algorithms>

Operations follow #msec("sec-operations") and also take `request` and `entry`. Let h be the
request digest, and N the request's `maxResultSize`. A step that requires a condition fails when it is false.

== Notation and primitives <sec-zkrdf-notation>

Section numbers in this paragraph refer to #cite("BBS-SIGNATURES"). The ciphersuite of §7.2.2 defines
the additive groups G1 and G2 of prime order r, their generators BP1 and BP2, the point P1 of G1 and the hash
operations. The pairing `pair` is h of §1.2, and `ser` is the serialization of §4.2.5.1 with 48,
96 and 32 bytes for elements of G1, elements of G2 and scalars. The functions `hash_to_scalar` (§4.2.2, including the output zero),
`create_generators` (§4.1.1), `calculate_domain` (§4.2.3) and `CoreSign` (§3.6.1) use the ASCII
string `API` of Table 3 as `api_id` and `HEADER` as `header`.

A #dfn[scalar] is an integer modulo r and a #dfn[point] an element of G1. `*` multiplies scalars or
scales a point, `‖` concatenates bytes and quoted text denotes ASCII. `I2OSP(n,8)` is n in eight
big-endian bytes, and `frame(t)=I2OSP(length(t),8) ‖ t`. `sha256` is SHA-256 #cite("FIPS180-4").

All methods use the second generator `H=hash_to_curve_g1("blinding",dst)` with the
#cite("RFC9380") suite of the ciphersuite and
`dst="SPARQ_ZKRDF_V1_PEDERSEN_BLS12381G1_XMD:SHA-256_SSWU_RO_"`. A point `BP1*m+H*s` is a #dfn[Pedersen
commitment] to m with opening (m,s).

#rid("ZKRDF-14") P MUST draw each random scalar uniformly from 1…r−1 with a cryptographic random
number generator and MUST use it for one proof attempt only.

== Supports, EstablishKey, ResultKind and DecodeTrustList <sec-zkrdf-supports>

*`Supports`* stops at the first failure.

+ Apply #rref("ZKRDF-30").
+ Fail on a credential check if `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated` occurs.
+ Require listed keys, `hidden` in `signatureMode`, a nonempty `domain`, `N ≥ 1` and the absence of
  `inputCommitment` (#mreq("VCQ-ANS-3")).
+ Build the key table and apply #rref("ZKRDF-36"), #rref("ZKRDF-28") and #rref("ZKRDF-4").

*`EstablishKey`* requires #rref("ZKRDF-9") and #rref("ZKRDF-10"). *`ResultKind`* applies
#rref("ZKRDF-5") and fails for any mode except `hidden`. *`DecodeTrustList`* always fails.

== Derive, Order and GraphName <sec-zkrdf-dataset>

A plan (Create 4) names one to four credentials. For each it gives the set of filled indices, the
placeholder label for each hidden subject or object position and the range keys.

#rid("ZKRDF-20") P MAY use any plan that passes `Derive`, `Order` and Answer View. The search for a plan is
outside this specification.

#rid("ZKRDF-41") Among the plans that give the same result, the holder service SHOULD choose one with the fewest views
and, among these, the shortest method proof or the fewest disclosed statements and terms. It SHOULD hide each filled subject and object
that neither the query, the result nor well-formedness requires to be visible, and SHOULD give one hidden term different labels where the proof does not need their equality.

*`Derive`* takes `mode`, `policy`, a base form and the plan. Failure raises
`CREDENTIAL_NOT_ADMITTED_ERROR`.

+ Require `mode` to be `hidden`. Set `issuer` to the key position of `verificationMethod`, and fail if it is absent.
+ Build the masked view from the plan and require it to be well formed.
+ Return the view form with the range keys whose labels occur in this view.

*`Order`* takes `mode` and view forms with their issuer records. Failure raises
`CREDENTIAL_NOT_ADMITTED_ERROR`.

+ Require `mode` to be `hidden`, coverage `view`, the method's profile in each record and the
  key position of each view to select the record of its verification method.
+ Require each label to stand for one term across all views.
+ For each range key require an interval of Compute Intervals at its variable and scope, and
  a hidden term that is a comparable literal of that kind and within that interval.
+ Apply #rref("ZKRDF-32") and return the view forms in the supplied order as C.

#rid("ZKRDF-19") `view` and `signatures` MUST follow the order of C. The holder service SHOULD choose this
order independently of withheld data.

#rid("ZKRDF-32") `Order` and `Verify` MUST fail if two views have the same issuer IRI, even under different
keys (#mreq("VCQ-DAT-5")).

#rid("ZKRDF-21") P MUST return only proofs whose masked views are well formed for their signed lists.

`GraphName(i)` returns the blank node labelled `g` followed by i in decimal.

=== Issuance link <sec-zkrdf-link>

The signature proof of a view is its issuance link (#mreq("VCQ-ISS-4")). It proves knowledge of a
signature, valid under the key at the view's position, over messages that include every visible
term and every line of a shown row at its position.

== Commit <sec-zkrdf-commit>

#rid("ZKRDF-23") `Commit` MUST require `mode=hidden` and an absent salt and return `k=sha256(json(views))`, where `views` is the
`view` array of C.

The committed data (#mreq("VCQ-STM-3")) are the ordered masked views with key positions, row
positions, visible terms and labels. They omit base forms, withheld triples, hidden terms, issuer signatures and range keys.

== Binding digest and proof challenge <sec-zkrdf-statement>

*Binding Digest* takes `request`, h and the key table and returns
`b=sha256(json([declaration,binding]))` for the two objects below.

*declaration*, members in order

#compact[
#table(columns: (auto,1fr),
  table.header([Member],[Value]),
  [`method`],[Method IRI],
  [`signature_mode`],[`mode` token from Table 3],
  [`cryptosuite`],[Suite string],
  [`evidence`],[`"selectively disclosed credentials"`],
  [`publicly_verifiable`],[`true`],
  [`complete`],[`false`],
  [`result_kind`],[Result kind string],
)
]

*binding*, members in order

#compact[
#table(columns: (auto,1fr),
  table.header([Member],[Value]),
  [`profile`],[`profile` string of Table 3, omitted for ASK v1],
  [`query`],[`request.query`],
  [`trusted_issuers`],[Array of the key records in key table order, each with `issuer`, `verification_method` and `key` as `hex(ser(PK))`],
  [`domain`],[`request.domain`],
  [`challenge`],[h as an array of 32 integers],
  [`max_result_size`],[N],
  [`max_presentation_bytes`],[`request.maxPresentationBytes`],
)
]

#rid("ZKRDF-24") V MUST compute b from the verifier service's stored request, and P from the request it
answers.

=== Proof challenge <sec-zkrdf-challenge>

#rid("ZKRDF-25") P and V MUST use one proof challenge per method proof, computed by *Compute Challenge*. It
takes b, k, `result` of Table 11, the transcripts of all signature proofs in view order followed by
those of all range proofs in `ranges` order, and `keys`, the range key objects in `ranges` order.

+ Set `public=sha256(json([b,k,result,keys]))` with b and k as arrays of 32 integers without padding.
+ Return `hash_to_scalar(frame(t_1) ‖ … ‖ frame(t_n) ‖ public, tag)` with the challenge tag of
  Table 3.

For compact matches, `keys` holds the range keys of `range_proof` in order, and Compute Range Challenges (@sec-zkrdf-aggregate) replaces step 2.

*Table 13. Binding of the statement (#msec("sec-binding"))*

#compact[
#table(columns: (auto,1fr),
  table.header([Field],[Bound through]),
  [`request`, `entry`],[h in `binding`, and the method and suite in `declaration`],
  [`policy`],[h, and the ordered `trusted_issuers`],
  [`inputCommitment`],[k, recomputed and hashed into the challenge],
  [`result`],[`result`, hashed into the challenge and compared after Convert Result],
  [`resultKind`],[`result_kind` in `declaration`],
  [`signatureMode`, `revealedRecords`],[Required to be `hidden` and empty],
)
]

== Signature proof <sec-zkrdf-sigproof>

*Layout* takes a masked view of n rows and assigns a visible message or a hidden position to each
of the positions 0 to 4n−1.

- A withheld row has four hidden positions without labels.
- A shown row has the four visible messages of Messages.
- A masked row has a hidden line position without a label. Each placeholder gives a hidden
  position with its label, and each other term a visible Term Message.

Layout fails unless `1≤n≤256`, at least one row is filled, each subject is an IRI or a placeholder, each predicate
is an IRI, and Term Message succeeds.

The transcript for points `a,b,d,T1,T2` is the concatenation of `I2OSP(R,8)` for the number R of visible
messages, `I2OSP(i,8) ‖ ser(msgs[i])` for each visible position i in ascending order, and
`ser(a) ‖ ser(b) ‖ ser(d) ‖ ser(T1) ‖ ser(T2) ‖ ser(dom)`.

*Init Signature Proof* takes PK, (A,e), `msgs`, the layout and the shared map `masks` from
labels to scalars.

+ Require a valid signature. Draw `r1,r2,eT,r1T,r3T`. For each hidden position i set `mT[i]=masks[label]`, or draw `mT[i]` if it
  has no label.
+ Compute the points and return their transcript.
  ```
  d  = B(msgs)*r2
  a  = A*(r1*r2)
  b  = d*r1 - a*e
  T1 = a*eT + d*r1T
  T2 = d*r3T + Σ_hidden H_(i+1)*mT[i]
  ```

*Finish Signature Proof* takes this state and the challenge c. It returns `a`, `b`, `d`, `e=eT+e*c`, `r1=r1T−r1*c`,
`r3=r3T−c/r2` and `hidden` with `mT[i]+msgs[i]*c` for each hidden position in ascending order.

*Verify Signature Proof* takes PK, the masked view, a `signatures` object and c.

+ Compute Layout, and require one entry z[i] of `hidden` per hidden position.
+ Require `a`, `b` and `d` to be non-identity, and c, `e`, `r1`, `r3` and every z[i] to be nonzero.
+ Require `pair(a,PK)=pair(b,BP2)`.
+ Compute the points and return their transcript with the pair (label, z[i]) for each labelled position.
  ```
  T1 = b*c + a*e + d*r1
  T2 = (P1 + Q_1*dom + Σ_visible H_(i+1)*msgs[i])*c + d*r3 + Σ_hidden H_(i+1)*z[i]
  ```

== Range proof <sec-zkrdf-range>

A range proof for an interval `(kind,lo,hi)` and a hidden literal of value x uses the integers
in Table 14. Its #dfn[width] w is the number of binary digits of Y−X, and 1 if X=Y.

*Table 14. Range statement*

#table(columns: (1.6fr,auto,1fr,1fr,1.7fr),
  table.header([Case],[Factor u],[Lower end X],[Upper end Y],[Hidden integer M]),
  [Kind integer, matches methods],[2],[`2*n(lo)`],[`2*n(hi)+1`],[`2*n(x)` for `xsd:integer`, `2*n(x)+1` for `xsd:unsignedInt`],
  [All others],[1],[Table 9 message of lo],[Table 9 message of hi],[Table 9 message of x],
)

The signed message m satisfies `u*m=M` modulo r. The lower side proves `M−X` and the upper side
`Y−M` in w binary digits.

*Init Range Proof* takes the interval, the literal and the mask t of its label. It requires X≤M≤Y and processes the
lower side with `D=M−X`, then the upper side with `D=Y−M`.

+ For i from 0 to w−1 let v be the binary digit of D at 2^i. Draw `s,q,cs,zs`. Compute
  `K=BP1*v+H*s`, `t_v=H*q` and `t_(1−v)=H*zs−(K−BP1*(1−v))*cs`. Append
  `ser(K) ‖ ser(t_0) ‖ ser(t_1)` to the transcript.
+ Draw N and append `ser(BP1*(u*t)+H*N)`.

*Finish Range Proof* takes this state and c.

+ For each digit set `z_v=q+s*(c−cs)` and `z_(1−v)=zs`. Set `c0=c−cs` if v=0 and `c0=cs` if v=1. Emit
  `commitment=K`, `c0` and `z=[z_0,z_1]`.
+ Let S be the sum of `s*2^i` over the side's digits. Set `response=N+c*S` for the lower side and `N−c*S` for the upper side.

*Verify Range Proof* takes the interval, both sides, the response z of the label and c. It requires w
digits per side and returns the transcript, lower side first.

+ For each digit append `ser(K) ‖ ser(H*z_0−K*c0) ‖ ser(H*z_1−(K−BP1)*(c−c0))`.
+ Let W be the sum of `K*2^i` over the side's digits. Set `V=BP1*X+W` for the lower side and `V=BP1*Y−W` for
  the upper side. Append `ser(BP1*(u*z)+H*response−V*c)`.

== Aggregated range proof <sec-zkrdf-aggregate>

Compact matches replaces Init, Finish and Verify Range Proof by one #dfn[aggregated range proof] for all m range keys, after
#cite("BULLETPROOFS") §4.3. The key at position j, from 0 to m−1, has an interval, the factor `u_j` and the hidden integer `M_j` of Table 14.
The proof shows that `M_j−X_j` is a sum of some of the key's weights, for the span `(X_j,d_j)` of its interval. The notation `⟨·,·⟩` is the
dot product of two vectors.

*Compute Span* takes an interval `(K,lo,hi)`.

+ Set `lo′=max(lo,least)` and `hi′=min(hi,greatest)` with the values of K in Table 14a. Fail if `lo′>hi′`.
+ Let X and Y be the ends of Table 14 for `(K,lo′,hi′)`, except that `Y=2*n(hi′)` if K is integer and hi′ lies outside 0…2^32−1. Return the
  #dfn[span] `(X,Y−X)`.

Key j has `w_j` #dfn[positions], the number of binary digits of `d_j`, or 1 if `d_j=0`. Its #dfn[weights] are `2^0,…,2^(w_j−2)` and then
`d_j−2^(w_j−1)+1`, so a key with `d_j=0` has one position of weight 0. The keys occupy `W=w_0+…+w_(m−1)` positions in order: weight t of
key j, counted from 0, is at position `o_j+t` with `o_j=w_0+…+w_(j−1)`. The vectors have length p, the least power of two that is at least W, or 0 if m=0.
Positions W to p−1 are #dfn[padding]. Let `κ=log2(p)`.

*Table 14a. Constants of the aggregated range proof.* Every comparable literal of a kind has a value from least to greatest. These bounds are fixed and need not be attained.

#compact[
#table(columns: (1fr,2.4fr),
  table.header([Item],[Value]),
  [Values of kind integer],[least −2^63, greatest 2^63−1],
  [Values of kind date],[least −719162, greatest 2932896],
  [Values of kind dateTime],[least `−62135647200*4096`, greatest `253402351199*4096+4095`],
  [Tag `gdst`, 75 bytes],[`SPARQ_ZKRDF_MATCHES_COMPACT_V1_BULLETPROOFS_`#dbr`BLS12381G1_XMD:SHA-256_SSWU_RO_`],
  [Vector generators, i from 0 to p−1],[`Gv[i]=hash_to_curve_g1("G" ‖ I2OSP(i,4), gdst)`, `Hv[i]=hash_to_curve_g1("H" ‖ I2OSP(i,4), gdst)`],
  [Generator U],[`hash_to_curve_g1("U", gdst)`],
  [Kind byte],[0x01 for integer, 0x02 for date, 0x03 for dateTime],
  [Challenge `ch(l)`],[`hash_to_scalar(T, tag ‖ l)` for the current transcript T, the challenge tag of Table 3 and a label l. The algorithm fails if it is 0. T stays unchanged.],
)
]

*Table 14b. Members of `range_proof`, in order*

#compact[
#table(columns: (auto,1fr),
  table.header([Member],[Value]),
  [`ranges`],[Array of pairs `[key,opening]` for j from 0 to m−1. The key has the form of `ranges` in Table 11. The opening has the point `commitment`, `V_j`, and the scalar `response`, `h_j`.],
  [`a`, `s`, `t1`, `t2`],[Points `A`, `S`, `T1`, `T2`],
  [`tau`, `mu`, `t`],[Scalars],
  [`rounds`],[Array of κ objects with the points `l` and `r`, which are `L_i` and `R_i` for i from 1 to κ],
  [`ends`],[Array of the two scalars a and b],
)
]

*Compute Range Challenges* takes `public` of Compute Challenge step 1, the transcripts t_1…t_n of the signature proofs in view order, the
kinds and spans of all range keys, the members of `range_proof` and one point `Ω_j` per key.

+ Set `T=public ‖ frame(t_1) ‖ … ‖ frame(t_n) ‖ frame(gdst) ‖ ser(BP1) ‖ ser(H) ‖ ser(U) ‖ I2OSP(m,8) ‖ I2OSP(p,8)`.
+ For each key in order append its kind byte and `ser(X_j) ‖ ser(d_j) ‖ ser(V_j) ‖ ser(Ω_j)`, with `X_j` and `d_j` as scalars.
+ If m=0, return `c=ch("C_")`.
+ Append `ser(A) ‖ ser(S)`. Set `y=ch("Y_")` and `z=ch("Z_")`.
+ Append `ser(T1) ‖ ser(T2)`. Set `x=ch("X_")`.
+ Append `ser(tau) ‖ ser(mu) ‖ ser(t)`. Set `g=ch("W_")`.
+ For i from 1 to κ append `ser(L_i) ‖ ser(R_i)` and set `v_i=ch("U_")`.
+ Append `ser(a) ‖ ser(b)`. Set `c=ch("C_")` and `β=ch("WEIGHT_")`.

`λ[o_j+t]` is `z^(2+j)` times weight t of key j, and λ is 0 at padding positions. `ψ[i]` is the
product of the `v_r`, for r from 1 to κ, at which the binary digit of i at 2^(κ−r) is 1, and 1 if there is none. π is the product of
all `v_j`.

*Verify Ranges* takes the range keys with their intervals, `range_proof`, the inputs t_1…t_n and `public`, the proof challenge c and, for each
key, the response `ρ_j` of its label.

+ If m=0, require `range_proof` to be absent. Otherwise compute the span of each key, apply Table 6 row 6, and require κ rounds and
  non-identity points in all members.
+ Set `Ω_j=BP1*(u_j*ρ_j)+H*h_j−V_j*c`. Run Compute Range Challenges and require its result c to equal the proof challenge. Return if m=0.
+ Set `δ=(z−z^2)*Σ_i y^i−Σ_j z^(2+j)*(X_j+z*d_j)`, with i from 0 to p−1 and j from 0 to m−1.
+ Compute the points and require `D2+D1*β` to be the identity.
  ```
  D1 = BP1*(t-δ) + H*tau - T1*x - T2*x^2 - Σ_j V_j*z^(2+j)
  D2 = A + S*x - H*mu + U*(g*(t-a*b)) + Σ_i (L_i*v_i + R_i*v_i^-1)
       - Σ_i Gv[i]*(z + a*ψ[i]) + Σ_i Hv[i]*(z + y^-i*(λ[i] - b*ψ[p-1-i]/π))
  ```

*Prove Ranges* takes the hidden integers and, for each key, the mask `θ_j` of its label. It computes the spans, applies Table 6 row 6 and
requires `X_j≤M_j≤X_j+d_j`. Every scalar and vector entry that it draws is random (#rref("ZKRDF-14")). It evaluates each challenge when
Compute Range Challenges defines it.

+ Draw `γ_j` and `η_j`. Set `V_j=BP1*M_j+H*γ_j` and `Ω_j=BP1*(u_j*θ_j)+H*η_j`. If m=0, compute c and return.
+ For each key let `e=M_j−X_j`, and let ℓ be 1 if `e≥2^(w_j−1)` and 0 otherwise. Set `aL[o_j+w_j−1]=ℓ`, and `aL[o_j+t]` for t below
  `w_j−1` to the binary digit at 2^t of `e−ℓ*(d_j−2^(w_j−1)+1)`. Set aL to 0 at padding positions and `aR[i]=aL[i]−1`. Draw α, σ, τ1,
  τ2 and the entries of sL and sR below W, and set their other entries to 0.
+ Compute the values up to `tau`, where l and r are vectors of length p.
  ```
  A   = H*α + Σ_i (Gv[i]*aL[i] + Hv[i]*aR[i])
  S   = H*σ + Σ_i (Gv[i]*sL[i] + Hv[i]*sR[i])
  l0[i] = aL[i] - z
  r0[i] = y^i*(aR[i] + z) + λ[i]
  r1[i] = y^i*sR[i]
  T1  = BP1*(⟨l0,r1⟩ + ⟨sL,r0⟩) + H*τ1
  T2  = BP1*⟨sL,r1⟩ + H*τ2
  l   = l0 + sL*x
  r   = r0 + r1*x
  t   = ⟨l,r⟩
  mu  = α + σ*x
  tau = τ2*x^2 + τ1*x + Σ_j z^(2+j)*γ_j
  ```
+ Let G be Gv and let `J[i]=Hv[i]*y^−i`. For i from 1 to κ split l, r, G and J into a lower half with index 1 and an upper half with
  index 2, and compute
  ```
  L_i = Σ G2*l1 + Σ J1*r2 + U*(g*⟨l1,r2⟩)
  R_i = Σ G1*l2 + Σ J2*r1 + U*(g*⟨l2,r1⟩)
  l = l1 + l2*v_i^-1        r = r1 + r2*v_i
  G = G1 + G2*v_i           J = J1 + J2*v_i^-1
  ```
+ Set a and b to the single entries of l and r. Obtain c and set `h_j=η_j+c*γ_j`.

== Evaluation on the masked views <sec-zkrdf-evaluation>

*Answer View* takes the masked views and the set of range keys. It runs the four algorithms of
this section in order and returns the output of Build Answer. A failure of any of them is a
failure of Answer View.

#rid("ZKRDF-6") V MUST evaluate the unmodified query with Answer View, preserving labels. A placeholder equals only a
placeholder with the same label.

=== Evaluate View <sec-zkrdf-evaluate>

A solution carries a #dfn[trace], which records the arm taken at each `Union` and the row used at each `Values`. Its #dfn[active
scopes] are scope 0 and the scopes of the recorded arms.

+ Let G be the set of filled triples of all views. Evaluate the pattern on G as a multiset of solutions, with `Join` in
  place of each `LeftJoin` and all comparisons left for step 2. For compact matches this step leaves only range comparisons,
  evaluates visible expressions and removes solutions by F1 to F3 (@sec-zkrdf-visible).
+ Keep a solution exactly when each compared variable v of each active scope s satisfies one of these tests against
  the interval of (s,v).
  - Its term is a placeholder with label l, and `(l,v,s)` is one of the range keys.
  - Its term is a comparable literal of the interval's kind with a value within the bounds.
  - For typed and compact matches, v occurs in no triple pattern of an active scope, and its term is a
    Table 10 literal of the interval's kind with a value within the bounds.
+ For ASK v1, fail if a compared variable of any solution of step 1 has a visible term that is no comparable
  literal of the interval's kind.
+ Fail if no solution remains, or if a remaining solution leaves a projected or grouping variable
  unbound or has no triple pattern in its active scopes.

=== Select Solutions <sec-zkrdf-select>

The #dfn[rank] of a solution is the sum of two parts. The first covers each subject, predicate and object position of every
triple pattern in the active scopes, except where the matched triple has predicate `cred:issuer` or predicate `rdf:type` and object
`cred:VerifiableCredential`. A predicate, a query constant or a projected variable
counts the UTF-8 length of its term form, or of `_:` and the label for a placeholder. Any other position counts 32. The second adds `652*w−2` for each
unprojected compared variable of each active scope, with w the width of its interval.

+ Partition the solutions into classes that agree on the key variables of the first matching case.
  - ASK has no key variables and therefore one class.
  - SELECT DISTINCT uses the projected variables. So does CONSTRUCT without `LIMIT` and without
    blank nodes in its template.
  - `GROUP BY` uses the grouping variables.
  - In every other case each solution forms its own class.
+ Represent each class by its first solution by rank and then tie order.
+ With `LIMIT` ℓ, sort the classes by the forms of the terms of their projected variables, in projection order and
  by code point, where the form of a placeholder is `_:` and its label and that of any other term is its term form, then by the rank and tie order of their representatives. Keep the first ℓ, and fail if there are fewer.

The #dfn[tie order] of two solutions follows from the first of these criteria that separates them.

- The traces, at the first `Union` or `Values` in the traversal of @sec-zkrdf-intervals at which they differ. An unused one
  precedes a used one, the left arm the right arm, and an earlier `Values` row a later one.
- The matched triples, at the first triple pattern of the active scopes at which they differ. Patterns are taken by ascending scope,
  then in traversal order, with each basic graph pattern in expansion order (@sec-zkrdf-forms). The triple
  that occurs first in the views, by view and then by row, precedes.

=== Check Multiplicity <sec-zkrdf-multiplicity>

This check applies to SELECT without `DISTINCT` and to CONSTRUCT when two selected solutions have equal
projections. It establishes that they remain different solutions after the placeholders are replaced by their terms. A grouping
variable is #dfn[public] if no selected solution binds it to a placeholder.

+ Partition the selected solutions by projection and trace, or for `GROUP BY` by projection and the terms of the
  public grouping variables. Consider each part of m≥2 solutions.
+ The #dfn[columns] of a part are the triple patterns of the scopes active in all its solutions. With `GROUP BY` only
  patterns whose variables are all grouping variables count. The #dfn[cell] of a solution in a column is the triple of G that the
  pattern matches.
+ Fail if two solutions of a part have equal cells in all columns and every grouping variable is public, which includes queries without
  `GROUP BY`.
+ A column is #dfn[strong] if one view contains all its cells or if all its cells are shown triples. The part is resolved if every two solutions
  differ in some strong column.
+ Add m(m−1)/2 for each unresolved part. Fail if the total exceeds N(N−1)/2.
+ For every two solutions of an unresolved part require one of these differences.
  - A grouping variable has different visible terms.
  - A column has different cells that occur in one common view, or that have different visible terms at the same position.

#rid("ZKRDF-40") V MUST apply Check Multiplicity with the limit in step 5.

=== Build Answer <sec-zkrdf-answer>

+ For ASK return `{"Ask":true}`.
+ Fail if a selected solution binds a projected variable to a placeholder. Sort the projections by their
  term forms, variable by variable, in code point order.
+ For SELECT fail if there are more than N rows. Return the projected variables and all rows, including duplicates.
+ For CONSTRUCT instantiate the template for each projection, numbered i from 0. Omit triples with an unbound variable, a literal subject
  or a predicate that is no IRI. In the expansion order of the template (@sec-zkrdf-forms), counting omitted triples, the first
  blank node is labelled `c<i>t0`, the next new one `c<i>t1` and so on. Return the distinct lines in ascending code point order. Fail if there are none or more than N.

*Convert Result* maps this output to the canonical result (#msec("sec-canonical-result")). `Ask` becomes the
canonical ASK result. `Select` becomes the canonical SELECT result with the same variables and rows in
canonical row order. `Construct` becomes the RDFC-1.0 canonical N-Quads of its lines. The methods
use no `EncodeResult`.

== Prove <sec-zkrdf-prove>

`Prove(request,entry,statement,witness)` receives C as witness. Steps 2 and 3 raise
`RESULT_NOT_PROVABLE_ERROR`, and other steps `PROOF_CREATION_ERROR`.

+ Compute the key table and b. Require `signatureMode=hidden`, empty `revealedRecords`, the result kind of Table 2 and
  `Commit` on C to equal `statement.inputCommitment`.
+ Apply Table 6 row 2 and the tests of `Order` to C.
+ Let `keys` be the distinct range keys of C in any order, which becomes the order of `ranges`, or for compact matches of `range_proof.ranges`. Run Answer View on C's masked views and `keys`. Require Convert Result of its
  output to equal `statement.result`.
+ Draw one mask per label, shared by all views. Run Init Signature Proof for each view in order and Init Range Proof for each
  range key in order, or for compact matches Prove Ranges.
+ Compute the challenge c, which Prove Ranges returns for compact matches, and finish all proofs with it. Fail if c or a response that Verify Signature Proof
  requires to be nonzero is zero.
+ Return the encoding of Table 11. Fail if it is longer than `maxPresentationBytes`.

#rid("ZKRDF-42") Towards the verifier service the holder service MUST report every failure of Create 4–14 as
`CONSENT_REFUSED_ERROR` (#mreq("VCQ-ALG-14")).

== Verify <sec-zkrdf-verify>

`Verify(request,entry,statement,methodProof)` runs at step 13 of #msec("sec-alg-verify").

+ Require `signatureMode=hidden`, empty `revealedRecords`, the result kind of Table 2 and an
  authorization set as `policy`. Compute the intervals, the key table and b.
+ Set `v=Parse(methodProof)`. Require `v.result_kind` to match the method and `v.request_digest=b`. Require
  `v.input_commitment` and `statement.inputCommitment` to equal `sha256(json(v.view))`.
+ Apply #rref("ZKRDF-32"). For each masked view require all of these conditions.
  - Its key position selects a key record, and Layout succeeds.
  - Exactly one filled row, the type row, has predicate `rdf:type` and object `cred:VerifiableCredential`.
  - Exactly one filled row has predicate `cred:issuer`. Its object is the record's issuer IRI, and its subject
    equals the subject of that type row.
  - Every filled row with predicate `rdf:type` has a visible object, and no row has predicate `vcq:verifiedIssuer`.
+ Require distinct range keys, which in compact matches are those of `range_proof`, each with an interval at its variable and scope and a label
  at a hidden position. Except for compact matches, require each side to have the interval's width.
+ Run Answer View on `v.view` and the range keys. Require its output to equal `v.result` and Convert Result of it to equal
  `statement.result`.
+ With `c=v.challenge` run Verify Signature Proof for each view under its record's key. Require equal
  responses for equal labels within and across views.
+ Run Verify Range Proof for each range key with the response of its label and require Compute Challenge to return c. For compact matches run
  Verify Ranges instead.

Steps may run in any order. V SHOULD complete the length and structure checks before pairings.

*Parse* requires Table 6 rows 1, 2 and 4, #rref("ZKRDF-12"), and the types of Tables 11, 12 and 14b. It requires valid absolute
IRIs, labels and literals, scalars below r, points in G1, one signature proof per view, and scope 0 for ASK methods.

= Security considerations <sec-zkrdf-security>

This section is non-normative. #cite("ZKSPARQL-SECURITY"), section
#link("../zksparql-security/#sec-sec-zkrdf")[`sec-sec-zkrdf`], gives the arguments. Every step has
the assurance “assumed” (#mreq("VCQ-MTH-6")).

== What the verifier has to trust <sec-zkrdf-trust>

The verifier trusts each listed issuer for every triple pattern, for the protection of its secret key, for #rref("ZKRDF-29") and
for listing each triple once (#rref("ZKRDF-38")).

== Stated assumptions <sec-zkrdf-assumptions>

#msec("sec-premises") defines the shared premises #mprem("DL-BLS12"), #mprem("CR-SHA256") and
#mprem("STORE"). The methods add these.

- #sadef("ZR1"): an extractor recovers valid signatures, messages and range openings, including those of the aggregated range
  proof, from accepted proofs with error at most ε1.
- #sadef("ZR2"): Issue Credential is existentially unforgeable under chosen messages, with forgery
  probability at most ε2 per key, also when the adversary sees keyed statement orders.
- #sadef("ZR3"): the arguments for soundness, completeness, binding and correlation in #cite("ZKSPARQL-SECURITY")
  are correct.
- #sadef("ZR5"): proofs can be simulated from the statement and the disclosures of @sec-zkrdf-learns.
- #sadef("ZR6"): `hash_to_scalar` behaves as an independent random function for each tag.
- #sadef("ZR8"): HMAC-SHA-256 under SK is a pseudorandom function in the presence of signatures under SK.

The label ZR4 is not used.

== Soundness and completeness <sec-zkrdf-soundness>

Let n be the number of key records with honest keys, qH the number of distinct inputs to `hash_to_scalar` and εDL
the probability of finding the discrete logarithm of H to base BP1, or for compact matches a nontrivial linear relation among BP1, H, U, `Gv` and `Hv`. #sadef("ZR7") is the resulting bound. A classical
adversary, which may own key records, obtains credentials from honest keys and achieves a false acceptance (#msec("sec-statement"), Definition 7, with the rewinding extractor of ZR1) with probability at most
`ε1+n·ε2+εDL+qH²/r+qH·2^67/r`. Here `r>2^254`, so `2^67/r<2^−187`. Except with this probability, the extracted witness satisfies S1–S4 for the stated result kind and is genuine. #mreq("VCQ-STM-1") is unmet for all methods against quantum adversaries (Table 15).

If Answer View succeeds on a C returned by `Order` and Table 6 and #rref("ZKRDF-44") are met, `Prove` returns a proof that every V
accepts, unless a value tested in its step 5, or a challenge of Compute Range Challenges, is zero.

== Binding, freshness and possession <sec-zkrdf-binding>

Two statements accepted with one proof differ with probability at most εSHA, which bounds SHA-256
collisions. The request challenge enters through h, so the producer knew valid signatures and messages after the
request was made. Another party may have supplied them. Under #mprem("STORE") the verifier service accepts each challenge once.

== Security by adversary <sec-zkrdf-table>

*Table 15. Properties of all methods*

#compact[
#table(columns: (1.6fr,1.6fr,1.6fr),
  table.header([Property],[Classical adversary],[Quantum adversary]),
  [Every disclosed row was signed by the issuer of its view],[Assumed: #sa("ZR1")–#sa("ZR3"), #sa("ZR6"), bound #sa("ZR7")],[Fails, by Shor's algorithm #cite("SHOR")],
  [Result kind of Table 2, equal labels, intervals],[As above with #mprem("DL-BLS12")],[Fails],
  [Statement binding],[Assumed: #mprem("CR-SHA256"), #sa("ZR3")],[The same],
  [Commitment fixes the masked views],[Assumed: #mprem("CR-SHA256")],[The same],
  [Commitment hides the views or fixes hidden terms],[Fails by construction],[Fails],
  [Hiding of withheld triples and hidden terms],[Assumed: #sa("ZR5")],[Assumed: #sa("ZR5"), also for recorded proofs],
  [Row positions reveal nothing about lines],[ASK v1 fails. Others assumed: #sa("ZR8")],[Fails once SK is computed from PK],
  [Unlinkability],[Fails (@sec-zkrdf-correlation)],[Fails],
  [Signature knowledge after the request],[Assumed: #sa("ZR1"), #sa("ZR3"), #sa("ZR6")],[Fails],
)
]

== Resource exhaustion <sec-zkrdf-limits>

Table 6 bounds parsing, pair comparisons and the number of point operations, and #rref("ZKRDF-43") bounds evaluation. A `REGEX` matcher that backtracks can exceed these bounds, whereas one that simulates an automaton
takes time proportional to the lengths of pattern and text. Verifier services bound query size and
connection time separately.

== Keys and versions <sec-zkrdf-keys>

Key positions select keys only from the stored request (#mreq("VCQ-STM-5")). Separate values of `API`, `HEADER` and
challenge tag keep signatures and proofs of one method invalid under another. A verifier withdraws a method by omitting it from requests.

= Privacy considerations <sec-zkrdf-privacy>

This section is non-normative.

== What the verifier learns <sec-zkrdf-learns>

- All shown triples, and the predicate and visible terms of each masked row.
- The issuer, verification method and number of statements of each credential, and the positions of filled rows. Under
  ASK v1 a position is the rank of the line among all lines of the credential.
- Equality of hidden terms with equal labels. Different labels leave equality open.
- For each range key, that the hidden term has the kind and lies in the interval. An interval with one value reveals that
  value. For kind integer in the matches methods the datatype stays hidden.
- One pair of points (a,b) per view with `b=a*SK`, fresh in each proof.
- In compact matches, that a shown term that joins with the variable of an `Extend` equals the value of the expression on shown terms.

A CONSTRUCT query makes every named variable of its pattern visible. A verifier that needs only a comparison uses a query blank node
or an ASK or SELECT query.

== Correlation <sec-zkrdf-correlation>

The classes are those of #mreq("VCQ-MTH-11"). All methods are linkable.

#compact[
#table(columns: (auto,1fr),
  table.header([Class],[Observations in the presentation and the method proof]),
  [Request-determined],[`requestDigest`, `proof.challenge`, `proof.domain`, `type`, `proof.proofPurpose`, `request_digest`, `result_kind`, interval widths, and `proof.proofMethod` and `signatureMode` if the request offers one choice],
  [Fresh],[Labels, points, responses, range commitments and `challenge`],
  [Recurring],[Key positions with issuer, verification method and key, number of rows, positions of filled rows, visible terms, equality pattern of labels, range keys, `input_commitment` and `inputCommitment` for equal views, and the proof length],
)
]

#rref("ZKRDF-37") reduces differences in the number of rows within one issuer and type.

== The holder's choices <sec-zkrdf-choices>

The choice of solutions, of credentials that share a triple and of labels can depend on withheld data, and the verifier sees the
outcome. #rref("ZKRDF-41") limits what the choice discloses. For approval (#mreq("VCQ-ALG-8")) the holder service shows the
holder the masked views, the range keys with their intervals and the result.

== Third parties <sec-zkrdf-third>

Filled rows may contain claims about people other than the holder. The operator of a holder service sees the complete credentials.

#set heading(numbering: none)

= Appendix A. Worked example and test vectors <sec-zkrdf-vectors>

This section is non-normative.

The issuer uses the secret key whose 32 bytes all equal 0x07. The example line is

```
<https://vocab.example/p> <https://vocab.example/born> "1990-01-02"^^<http://www.w3.org/2001/XMLSchema#date> .
```

#compact(size: 8pt)[
#table(columns: (auto,1fr,1fr,1fr),
  table.header([Method],[K (@sec-zkrdf-order)],[Sort key of the line],[Message `f(line)`]),
  [ASK v3],[`b5d82e6c717af6c6`#dbr`66052e8d80d08f65`#dbr`dbf4f724315c8845`#dbr`cc56cb63a4479f3d`],[`a1f8a5fc3d6b21de`#dbr`6ad261d3778fbd77`#dbr`ea473e5e4c0b3513`#dbr`a514b519bdcbd13f`],[`21b95c207f5c50aa`#dbr`33816d0575a34b1f`#dbr`18a56e910846eb60`#dbr`5eb1a56ab1ef97cc`],
  [Ordered matches],[`79d1f6db0bbde7d4`#dbr`11cef1269dbf90f7`#dbr`beb068889dd4be6c`#dbr`29ff8adea3f91a22`],[`467b617dff5cd474`#dbr`234cdd3630082955`#dbr`81971e594aff1ee9`#dbr`362f6626da5f3cec`],[`726a385a76313197`#dbr`f59232a99cedd039`#dbr`4ebc8e8fcb8ec165`#dbr`b75770019a5f397e`],
  [Typed matches],[`9d5bd2bfe4518fcf`#dbr`1ba319581988e8b7`#dbr`8e539273d6d25cd6`#dbr`8dc946d3cebd4097`],[`f6f6d8a039a40ec8`#dbr`579fb618ae5999aa`#dbr`26eb9c9afb05ba9d`#dbr`3d320770b38be62a`],[`4fc1953b2a996544`#dbr`1097b7c52a91afa8`#dbr`316ca04e6f1c28f0`#dbr`3dfc1c16512b683d`],
  [Compact matches],[`3bfbe77ca7058e14`#dbr`3e6487627f01bc0c`#dbr`354be6b6ac387466`#dbr`059c3a1575493a23`],[`04dabb71a2f9ee23`#dbr`ab1106de586c3390`#dbr`ade35194a890dfdc`#dbr`58badf5b5605f979`],[`2c73679448677b32`#dbr`6e9188490fe38986`#dbr`896b979bb57976ac`#dbr`9e6cc1d14230e017`],
)
]

The date has value 7306 and message 27670116110564334731. The literal `"2026-12-24T12:00:00Z"^^xsd:dateTime`
has `s=1798113600`, value 7365073306440 and message 46116867549347185481.

The interval `(integer,18,65)` has the span `(2^64+38,95)`, 7 positions and the weights 1, 2, 4, 8, 16, 32 and 32. The aggregated range
proof has these constants. The last row is the proof challenge for m=0 when `public` consists of 32 zero bytes and no signature transcript
precedes `frame(gdst)`.

#compact(size: 8pt)[
#table(columns: (auto,1fr),
  table.header([Value],[Encoding]),
  [`Gv[0]`],[`a1683b7181ba881798268dec065f645b`#dbr`fcf0ae73851f03a68b849e3bbc1edce8`#dbr`f684780c6dc27fc827a06089ec566c38`],
  [`Hv[0]`],[`8fc31aa25161b9c639abf0ac6c2d3296`#dbr`f715ab806a565b67ea019f2caab27890`#dbr`543030f180a6955ff3905f1cfaa35bcb`],
  [`U`],[`a6ebf343fa66839a13a82b37567dfb5a`#dbr`ac72aa1e9e5906f19c4a1867cc8893e4`#dbr`75898f8334045b4eb43b4462547c333d`],
  [`c`],[`09cd3d432b06a8596b726df179ea2e33`#dbr`1ebf8cf87d78cc4f5e7b089420bb1e3c`],
)
]

#cite("ZKSPARQL-IMPL") plans vectors for every operation (#mreq("VCQ-MTH-7")). The
#link("https://w3id.org/sparq/vcq/vectors/index.json")[vector index] lists their status.

= Appendix B. Implementation status <sec-zkrdf-status>

This section is non-normative. The crate `crates/sparq-zkrdf` and the adapter `proof-methods/answers` of the sparq repository
implement the methods of Table 2 that are not superseded at sparq revision `8a2cd2a91`, which has not merged. The main branch has all of them except compact matches. #cite("ZKSPARQL-IMPL") records entry points and tests.

= Appendix C. Requirement index <sec-zkrdf-req-index>

*Table 16. Requirements and the components they bind*

The letters are those of @sec-zkrdf-conformance. “Issuer” and “Holder service” denote the parties.

#compact[
#table(columns: (auto,1fr,auto),
  table.header([Identifier],[Subject],[Binds]),
  [#rref("ZKRDF-1")],[Prover outputs],[P],
  [#rref("ZKRDF-2")],[Verifier outputs],[V],
  [#rref("ZKRDF-3")],[Issuer outputs],[I],
  [#rref("ZKRDF-4")],[Query fragment],[P, V],
  [#rref("ZKRDF-5")],[Result kind],[P, V],
  [#rref("ZKRDF-6")],[Evaluation with labels],[V],
  [#rref("ZKRDF-7")],[Public key encoding],[I, P, V],
  [#rref("ZKRDF-8")],[Key table],[P, V],
  [#rref("ZKRDF-9")],[Empty verification key],[E],
  [#rref("ZKRDF-10")],[Parameters],[E],
  [#rref("ZKRDF-11")],[Limits],[I, P, V],
  [#rref("ZKRDF-12")],[Encoding of method proofs],[MP, P, V],
  [#rref("ZKRDF-13")],[Placeholder labels],[MP, P],
  [#rref("ZKRDF-14")],[Random scalars],[P],
  [#rref("ZKRDF-15")],[Graph admitted for issuance],[I],
  [#rref("ZKRDF-16")],[BBS parameters],[I, P, V],
  [#rref("ZKRDF-17")],[Reading credentials],[P],
  [#rref("ZKRDF-19")],[Order of views],[P, holder service],
  [#rref("ZKRDF-20")],[Permitted plans],[P],
  [#rref("ZKRDF-21")],[Well-formed views],[P],
  [#rref("ZKRDF-23")],[Dataset commitment],[P, V],
  [#rref("ZKRDF-24")],[Source of the binding digest],[P, V],
  [#rref("ZKRDF-25")],[Proof challenge],[P, V],
  [#rref("ZKRDF-28")],[Key table validity],[P, V],
  [#rref("ZKRDF-29")],[Lists signed under a profile],[Issuer],
  [#rref("ZKRDF-30")],[Registered suites],[P, V],
  [#rref("ZKRDF-31")],[Result at Create 8],[Holder service],
  [#rref("ZKRDF-32")],[One view per issuer],[P, V],
  [#rref("ZKRDF-33")],[In-proof hash],[P, V],
  [#rref("ZKRDF-35")],[Verify Credential],[P],
  [#rref("ZKRDF-36")],[Expanded IRIs in the policy],[P, V],
  [#rref("ZKRDF-37")],[Equal statement counts],[Issuer],
  [#rref("ZKRDF-38")],[Statement order],[I],
  [#rref("ZKRDF-40")],[Multiplicity limit],[V],
  [#rref("ZKRDF-41")],[Least disclosure],[Holder service],
  [#rref("ZKRDF-42")],[Uniform refusal],[Holder service],
  [#rref("ZKRDF-43")],[Evaluation limit],[V],
  [#rref("ZKRDF-44")],[Evaluation size of a proof],[P],
  [ZKRDF-18, ZKRDF-22, ZKRDF-26, ZKRDF-27, ZKRDF-34, ZKRDF-39],[Retired],[],
)
]

= Appendix D. Revision history <sec-zkrdf-revisions>

This section is non-normative.

*14 December 2026.* First publication as a proof method specification.

*16 December 2026.* Method `urn:sparq:vcq:method:zkrdf:v2`.

*24 December 2026.* Methods of Table 2, matches of SELECT and CONSTRUCT queries, keyed statement order, and compact
matches with visible expressions and an aggregated range proof. Verifiers of compact matches refuse uppercase hexadecimal, and the text states that verifiers of the other methods accept either case.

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
  ("BULLETPROOFS", [Bünz, B.; Bootle, J.; Boneh, D.; Poelstra, A.; Wuille, P.; Maxwell, G. #emph[Bulletproofs: Short
    Proofs for Confidential Transactions and More]. IEEE Symposium on Security and Privacy, 2018.
    https://doi.org/10.1109/SP.2018.00020.]),
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C
    Working Draft, 22 November 2026.
    https://www.w3.org/TR/2026/WD-rdf12-n-triples-20261122/.]),
  ("RFC2104", [Krawczyk, H.; Bellare, M.; Canetti, R. #emph[HMAC: Keyed-Hashing for Message
    Authentication]. RFC 2104, IETF, February 1997. https://www.rfc-editor.org/rfc/rfc2104.]),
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
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this site as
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
  ("ZKRDF", [Braun, C. H.-J.; Wright, J.; Käfer, T. #emph[Proving Soundness of SPARQL Query
    Results Using Selective Disclosure of RDF Datasets and Zero-Knowledge Proofs]. ESWC 2026,
    LNCS 16549, pp. 297–318, Springer, 2026. https://doi.org/10.1007/978-3-032-25156-5_16.]),
  ("ZKRDF-SEM", [Braun, C. H.-J.; Käfer, T. #emph[RDF-Based Semantics for Selective
    Disclosure and Zero-Knowledge Proofs on Verifiable Credentials]. ESWC 2025, LNCS 15718,
    Springer, 2025. https://doi.org/10.1007/978-3-031-94575-5_21.]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 24 December 2026. Published on this site as
    `zksparql-implementation-report`.
    #link("../zksparql-implementation-report/")[../zksparql-implementation-report/]]),
))
