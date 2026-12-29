// zksparql-query-plan: the mapping from query text to a canonical query plan.
#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#let title = "Query Plans for Zero-Knowledge SPARQL Proofs"
#set document(title: title)
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left, inset: (x: 5pt, y: 4pt))
#show table: set text(size: 9pt)
#show raw: set text(size: 0.92em)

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

#{
  show "Untitled Specification": title
  spec-head()
}

#intro-section("abstract", "Abstract")[
  A query plan is a graph of bounded tables that a zero-knowledge proof method
  evaluates in place of a SPARQL query. This document maps the text of a query to
  its plan and fixes the bytes and the hash that identify it.
]

#sotd()

This document specifies draft plan format versions 6, 7 and 18 (#rref("PLAN-44")).
#cite("ZKSPARQL-IMPL") records the implementation status.

= Scope and conformance <sec-plan-scope>

#cite("ZKSPARQL-ANSWERS") defines requests, results, the issuer graph and canonical term and row order.
Proof methods such as #cite("ZKSPARQL-CIRCUIT") select a circuit by plan hash and may admit fewer queries.
#cite("ZK-TERM-ENCODINGS") defines key classes.
The prefix `vcq:` denotes `https://w3id.org/sparq/vcq#`.
BCP 14 (#cite("RFC2119"), #cite("RFC8174")) applies to uppercase MUST.

*Table 1. Inputs besides the query*

#table(columns: (1.1fr, 2.9fr),
  table.header([*Input*], [*Value*]),
  [Limits c, q, r], [Positive numbers of credentials, quads per credential and rows per table],
  [Quad bounds], [Optional array of c integers in 1…q],
  [Row bounds], [Optional array of one row capacity per node],
  [Profile], [Opening profile (Table 9), by default `solid`],
  [Checks], [Sum of holder binding 1, status 2, validity 4 and freshness 8],
  [Suite], [`schnorr` (default), `lms-poseidon2-merkle-2026` or `mldsa44-poseidon2-merkle-2026`],
  [Commitment], [SHA-256 (default) or Poseidon2],
)

#rid("PLAN-1") A planner MUST round the limits (@sec-plan-buckets), parse (@sec-plan-algebra) and admit (@sec-plan-admission) the query, lower it (@sec-plan-lowering), split the release record (@sec-plan-release),
complete the folded list (@sec-plan-widths), set the capacities (@sec-plan-capacities) and encode and hash the plan (@sec-plan-bytes), in this order.
It MUST refuse a query that violates a condition or contains a construct without a rule in this document.

= Data model <sec-plan-model>

#rid("PLAN-2") A #dfn[plan] MUST contain a query form, a result node, a release record, capacities,
a #dfn[folded list] of parameters whose terms the plan bytes include, a template for CONSTRUCT and at most 256 nodes and 1024 parameters.
Nodes, variables and parameters are numbered from 0 in creation order.

A #dfn[node] has an operator, a schema of at most 16 distinct variables, a row
capacity and an order flag (default 0). A #dfn[slot] is a variable or a parameter.
A #dfn[parameter] is an RDF term or an #dfn[index], an unsigned 32-bit integer.
A #dfn[folded parameter] is one that enters the folded list when it is created.
#dfn[Internal variables] differ from all query variables. In sorting by name they come first, in creation order. No node binds the internal variables `#error` and `#invalid`.

Tables 2 to 4 list fields in encoding order. n is a
node, v a variable, p a parameter, s a slot, u an integer, f a flag, E an
expression and P a predicate. `x?` is optional and `[x]` is a list.
SPARQL algebra names have the semantics of #cite("SPARQL12-QUERY") §18.
Filter, XFilter, Distinct, Slice, Substitute, Capture without parent and Graph with an IRI keep the schema of n and its order.
Unless a table states another, the schema of any other node is the union of the schemas of the inputs except κ (Table 3), the variables of the slots
and those that the operator binds, by ascending number.

*Table 2. Base operators*

#table(columns: (auto, auto, 1.7fr, 2.2fr),
  table.header([*Tag*], [*Operator*], [*Fields*], [*Result*]),
  [0], [Unit], [], [One empty solution],
  [2], [Join], [n, n], [Join],
  [3], [Filter], [n, E], [Filter],
  [4], [Project], [n], [Project with duplicates. Schema as listed],
  [5], [Distinct], [n], [Distinct],
  [6], [Slice], [n, p offset, p? limit], [Slice in the row order of the proof method],
  [7], [Values], [[[p?]]], [The rows, unbound where p is absent. Schema as listed],
  [8], [Extended], [u length, Table 3 bytes], [Table 3],
  [9], [Scan], [s, s, s], [Distinct mappings matching the default graph],
  [10], [Ordered], [n, [u column + 1 or 0, f absolute, f descending], f distinct, p offset, u limit parameter or 2³² − 1], [Sort by the keys, project, keep the first of equal rows if distinct, then slice. Schema as listed],
  [11], [Concat], [n input, n groups, [u key column], u column, f distinct, u length, separator bytes], [GROUP_CONCAT of the column per group. Schema of the groups, then the output],
)

*Table 3. Extended operators.* κ is a node whose single row is the
#dfn[captured solution]. g is a graph index, 0…C−1 for a credential or C for the issuer graph.

#table(columns: (auto, auto, 1.7fr, 2.3fr),
  table.header([*Tag*], [*Operator*], [*Fields*], [*Result*]),
  [0], [LeftJoin], [n, n, κ?, E?], [LeftJoin, with condition true if E is absent],
  [1], [Minus], [n, n], [Minus. Schema of the left input],
  [2], [Union], [n, n], [Union],
  [3], [Extend], [n, v, s, κ?], [Binds v to the slot value],
  [4], [XFilter], [n, κ?, P], [Filter],
  [5], [Capture], [n, u row, κ? parent], [The numbered row in that order, merged with the parent row. Schema of both],
  [6], [XScan], [κ, g?, s, s, s], [Scan of one graph for matches compatible with κ],
  [7], [XUnit], [κ], [One empty solution if κ has a row],
  [8], [GraphSeed], [κ, g credential, g name, s selector], [κ if the selector admits g. Schema of κ],
  [9], [Graph], [n, κ, g, s selector], [Binds the selector to the name of g],
  [10], [Substitute], [n, κ], [Rows compatible with κ],
  [11], [Group], [n, [v key], [aggregate]], [Group and Aggregation. Schema of keys, then outputs],
  [13], [GraphScan], [κ?, s selector, s, s, s], [Scan of the graphs that the selector admits],
  [15], [BindBoolean], [n, v, κ?, P], [Binds v to P, unbound on error],
  [16], [XJoin], [n, n], [Join],
  [17], [PathReach], [n steps, p? seed, quantifier, (κ, g)?], [Distinct pairs of the path `+` (byte 0), `*` (1) or `?` (2) over the steps. Schema of source and target],
  [18], [PathMatch], [n, s, s], [Pairs matching two endpoints. Schema of the slots],
  [19], [PathNegated], [s, s, [p], (κ, g)?], [NegatedPropertySet],
  [20], [PathReach], [n origins, u column, fields of tag 17], [PathReach from the origin values],
  [20], [Compute], [n, [v, E]], [Binds each v to its E, unbound on error],
)

An aggregate has the fields v output, one byte, v? operand, a zero byte (only if evaluated) and f distinct.
The byte is (`COUNT(*)` 0, COUNT 1, SUM 2, MIN 3, MAX 4, AVG 5, SAMPLE 6),
plus 64 if marked lexical, plus 128 if marked evaluated (#rref("PLAN-19")).

*Table 4. Expressions E, predicates P and arithmetic trees A*

#table(columns: (auto, 1.4fr, 2fr),
  table.header([*Tags*], [*Form*], [*Fields*]),
  [E 0], [Term], [s, class byte for a parameter],
  [E 1], [Compare], [comparison byte, E, E],
  [E 2, 3, 4], [And, Or, Not], [E, E (Not has one)],
  [E 5], [In], [E, [E]],
  [E 6], [InList], [E, p start, p count, u 16 only in Filter],
  [E 7], [Call], [operation byte, [E]],
  [P 0 or 9], [Expression], [E],
  [P 1], [Exists], [[n], one node per input row],
  [P 2, 3, 4], [Not, And, Or], [P, P (Not has one)],
  [P 5, 8, 10 or 11], [Arithmetic], [comparison byte, A, A],
  [P 6], [SemiJoin], [n, true if a row is compatible],
  [P 7], [Membership], [v, p start, p count, u 16],
  [A 0], [Term], [s],
  [A 1, 2, 3], [Add, Subtract, Multiply], [A, A],
)

Comparison bytes are `=` 0, `<` 1, `<=` 2, `>` 3 and `>=` 4. With κ in the operator, Expression has its second tag. Arithmetic has tag 5, with κ 8, and beneath P And
or Or 10, with κ 11.

#rid("PLAN-3") The #dfn[class] byte MUST be 0 for an IRI, 1 for datatype `xsd:integer`
or `xsd:decimal`, 2 for `xsd:date`, 3 for `xsd:dateTime`, 4 for `xsd:boolean`,
5 for `xsd:string` and 6 for other literals.

*Table 5. Operation codes.* Codes from 32 are #dfn[lexical]. Their first argument is a variable.

#table(columns: (auto, 1fr),
  table.header([*Codes*], [*Operations in ascending order*]),
  [9–17], [BOUND, isIRI, isBLANK, isLITERAL, isNUMERIC, sameTerm, IF, COALESCE of two arguments, Matches (same term or both unbound)],
  [32–36], [STR, LANG, DATATYPE, STRLEN, ENCODE_FOR_URI],
  [40–48], [YEAR, MONTH, DAY, HOURS, MINUTES, SECONDS, TZ, TIMEZONE, `xsd:dateTime` cast],
  [50–59], [STRSTARTS, STRENDS, CONTAINS, STRBEFORE, STRAFTER, CONCAT, LANGMATCHES, STRLANG, STRDT, SUBSTR],
  [60–67], [SHA256, SHA384, SHA512, IRI, UCASE, LCASE, REGEX, REPLACE],
  [70–77], [`+`, `-`, `*`, `/`, reversed `-`, reversed `/`, unary `+`, unary `-`],
  [78–81], [ABS, ROUND, CEIL, FLOOR],
  [82–87], [Casts to `xsd:integer`, `decimal`, `float`, `double`, `boolean`, `string`],
  [88, 89], [NumericPredicate, LiteralComparison. The first argument is a variable of the second, a boolean expression over RDF terms that gives the result],
)

Codes 9–14, 17, 50–52, 56, 66, 86, 88 and 89 are #dfn[boolean].

= Ordered algebra <sec-plan-algebra>

#rid("PLAN-4") The planner MUST parse the text by the #cite("SPARQL12-QUERY") grammar and its syntax restrictions
and translate it by §18.3 with the choices below, operators of one precedence level associating leftwards. It MUST preserve lexical forms, lowercase language tags
and refuse updates, DESCRIBE, dataset clauses and text nested more than 128 levels deep.

#rid("PLAN-5") Triples MUST expand as follows.

+ Emit the triples nested in a subject, those nested in the objects of its property list, then its own triples, all by predicate and object in text order.
+ Give each `[]` and collection cell a fresh blank node. Process the cells from last to first, emitting `rdf:first`, `rdf:rest`, then the triples nested in the item.
+ Remove an outermost inverse by swapping the endpoints. A single IRI or variable gives a triple and any other path a Path pattern.
+ Collect consecutive triples in a basic graph pattern (BGP). Join the BGPs and Paths of one triples block leftwards. #rref("PLAN-6") treats the result as one element.

A negated property set becomes that of its direct members, the inverse of that of its inverse members
or the Alternative of both in this order.

#rid("PLAN-6") A group MUST start from the empty BGP and process its elements in text order.

+ Joining removes an empty BGP, concatenates two BGPs and otherwise forms Join.
+ OPTIONAL forms LeftJoin. An outermost Filter of the optional group becomes its condition.
+ MINUS forms Minus and BIND forms Extend.
+ Combine the FILTERs by And in one Filter around the completed group. If a group without FILTER is a Filter, form Join of the empty BGP and this Filter.

#rid("PLAN-7") A sign directly before digits at the start of an operand MUST belong to the number.
`!=`, `NOT IN` and `NOT EXISTS` give Not of `=`, In and Exists.

#rid("PLAN-8") Each query level MUST be built in this order.

+ Replace each distinct aggregate (function, DISTINCT, operand, separator) by an internal variable, in order of first occurrence.
+ Extend the WHERE pattern by each GROUP BY key that is not a plain variable, using its alias or an internal variable. Apply Group with the keys in order, or without keys for aggregates alone.
+ Filter by the HAVING conditions, combined by And. Join trailing VALUES.
+ Extend by the SELECT expressions in order. `*` denotes the in-scope names sorted by code point. ASK and CONSTRUCT project `*`.
+ Apply OrderBy, Project, Distinct, then Slice with default offset 0. REDUCED gives Distinct.

= Admission <sec-plan-admission>

#rid("PLAN-9") Outside a template the planner MUST refuse
SERVICE, triple terms, literals with a base direction and functions absent from Table 5.

#rid("PLAN-10") The planner MUST give every pattern one state by Table 6: Outside, Exists, Count, Bindings, All or Capture(S). The query pattern has state Outside, the pattern of an EXISTS state Exists. Capture(S) tracks the variables S, All every variable. _Read_ maps Outside to itself, Capture and All to All and the others to Bindings. A pattern _requires_ of a child those in-scope variables of the child that are tracked or that its own expression reads, including within EXISTS.

*Table 6. States of children and refusals*

#table(columns: (1.1fr, 4fr),
  table.header([*Pattern*], [*State of the children, or refusal*]),
  [Filter, Extend], [Capture(required) if this set is not empty and one of these holds. Otherwise Read for Filter and the same state for Extend.
  - The state is Outside, and the expression contains EXISTS or the pattern is a Filter over consecutive Extends of which one contains EXISTS.
  - The state is Capture, and the pattern is a Filter, extends a tracked variable or contains EXISTS.],
  [Join, Minus, LeftJoin], [In Capture, or in Outside with a condition containing EXISTS, Capture of the required and shared variables, or Outside if the state is Outside and this set is empty. If LeftJoin requires nothing of a right child that is a Slice of length 1, omit the shared variables and give this child Outside. LeftJoin in Exists gives Exists. Otherwise Read.],
  [Union, Project, Graph with IRI], [Same state.],
  [Distinct], [Read in Count, otherwise the same state.],
  [Graph with variable, OrderBy], [Read.],
  [Group], [Read. Refuse if the output of SAMPLE, MIN or MAX is tracked.],
  [Slice], [Same state in Outside. For length 0, Outside from Capture and All, otherwise Exists. Count from Exists with a positive offset. Otherwise the same state, but refuse Bindings, Capture and All, unless the Slice has no length and offset 0.],
  [Path], [Refuse in Exists, Count and Bindings unless the path is a fixed chain (#rref("PLAN-18")).],
)

= Lowering <sec-plan-lowering>

== Identifiers and nodes <sec-plan-append>

#rid("PLAN-11") Lowering MUST number a variable at its first use and create a
parameter for every occurrence of a constant. Each blank node label of a pattern is an
internal variable. The rules name items in creation order, left before right and input before operator.

#rid("PLAN-12") #dfn[Appending] a node MUST first fold its predicate if it is a Filter or XFilter
(@sec-plan-folding). Then assign the next number and the capacity from its row count.
The count is R (@sec-plan-buckets) unless one of these is smaller.

- Union: the sum of the counts of both inputs.
- Join with an input count below R: the product of both counts, where a Scan counts at most D.
- Substitute or a #dfn[row operator] (Filter, XFilter, Project, Distinct, Slice, Compute, Extend, BindBoolean, Minus): the count of the (left) input.

The capacity is 1 for the count 1 and otherwise the count rounded as r.

== Patterns <sec-plan-patterns>

#rid("PLAN-13") The planner MUST lower each algebra pattern by Table 7. The captured solution κ and
the graph slot g are absent at the root and pass to the inputs.

An #dfn[exact tree] is `+`, `-` or `*` reached from an expression through comparisons, And, Or and Not alone. An #dfn[elementary] expression has neither EXISTS nor an exact tree.
The root is in #dfn[outer mode]. Without κ, the input of Distinct or Slice has the mode of its operator, or outer for extended mode.
The input of Ordered, of a Project in outer mode and of an elementary Filter in outer or base mode is in #dfn[base mode].
Other patterns are in #dfn[extended mode]. Rules for base mode also hold in outer mode. #dfn[Member mode] applies throughout the input of Ordered, of Group and, without κ, of Distinct.

*Table 7. Patterns*

#table(columns: (1.1fr, 4fr),
  table.header([*Pattern*], [*Nodes*]),
  [OrderBy], [An optional Slice of an optional Distinct of an optional Project of OrderBy gives one Ordered (@sec-plan-modifiers). Refuse with κ or g.],
  [BGP], [One Scan per triple in order, or XScan with κ, joined leftwards. An empty BGP gives Unit, or XUnit with κ.],
  [Join], [Lower the factors of nested Joins in order. Start from the factor with the widest schema and repeatedly join that which shares most variables with the result, the earliest on ties.],
  [Union, Project, Distinct], [The inputs, then the operator.],
  [Minus], [Both inputs, then the first applicable case. Follow κ through GraphSeed nodes to the first other node o. N holds the variable selectors of these GraphSeed nodes.
  - Without κ, Minus.
  - XFilter(left, Not(SemiJoin(right))) without κ, if o surely binds a variable or both inputs surely bind the same variable of N.
  - Minus, if o has no variables and no variable of N is in the schemas of both inputs.
  - Otherwise refuse.],
  [LeftJoin], [@sec-plan-optional],
  [Extend, Filter], [@sec-plan-filter],
  [Graph], [@sec-plan-graph],
  [Path], [@sec-plan-paths],
  [Group], [@sec-plan-group. Refuse with κ.],
  [Values], [Values of at most r rows, with parameters by row, then Substitute with κ.],
  [Slice], [The input, an index for the offset, one for any length, then Slice. Refuse an offset or a length above 2³² − 1, also in Ordered.],
)

A node #dfn[surely binds] a variable of its schema in these cases.

- It is a Scan, XScan, GraphScan, PathMatch, PathNegated or a Values whose rows all bind the variable.
- It is a Graph with the variable as selector or a Capture whose parent surely binds the variable.
- One input of a Join or XJoin, both inputs of a Union, the input of a Group with the variable as key, or the (left) input of a row operator, LeftJoin, Substitute, Ordered, Concat, Capture or Graph surely binds it.

For ASK, omit the outermost Project if its input is a Path or a BGP with a blank node as
subject or object. Lower such a BGP by these steps.

+ Append and reserve (@sec-plan-members) one Scan per triple and list them.
+ Find the first listed node L whose variables that occur in other listed nodes all occur in one of these. Let M be the first such node.
+ Replace M by XFilter(M, SemiJoin(L)), reserve it and remove L. Repeat until no such L exists, then join the list leftwards.

== Captures and EXISTS <sec-plan-exists>

#rid("PLAN-14") #dfn[Bounding] a node MUST set its capacity to the least capacity along its chain of inputs through row operators and Substitute and, if the chain ends in Unit, XUnit or Values, at most to the rounded number of rows, at least 2.
The #dfn[capture count] of a node is its capacity after bounding it and, in member
mode or if already reserved, reserving it and applying member bounds.

#rid("PLAN-15") EXISTS of G over input n, only beneath And, Or and Not, MUST give the first applicable predicate.

+ Without κ and g, SemiJoin of the lowered G in one of these cases.
  - G has only BGPs without blank nodes, Joins, Graphs and Filters. Its Filters contain no EXISTS or BOUND and read only variables of their input. G shares variables with n, all bound in every row of n. Scan and GraphScan bind their variables, Joins those of both inputs, and Filter, XFilter, Project, Distinct, Extend, BindBoolean and Capture without parent those of their input.
  - R² ≥ 256, G is a BGP and n is a Join whose left input is a Capture without parent. First set the capacity of the Capture to 2 and that of n to the bounded capacity of its right input.
  - G is a BGP of one triple and c·q ≤ r.
+ Exists with one node for each row i below the capture count of n, namely G lowered with the captured solution Capture(n, i, κ).

== OPTIONAL <sec-plan-optional>

#rid("PLAN-16") For LeftJoin the planner MUST lower both inputs to a and b, then use
the first applicable case. The condition e is #dfn[merge sensitive] if N, T or K (@sec-plan-columns) holds for a leaf beneath And, Or and Not.

+ If a is XUnit and e exists without EXISTS, bound a and b, filter b by e to b′ and append LeftJoin(a, b′, κ).
+ If e is absent, or elementary and not merge sensitive, bound a and b and append LeftJoin(a, b, κ, direct form of e).
+ If e contains no EXISTS or BOUND, is merge sensitive and reads no variable of b, prepare e over a in merged form (@sec-plan-filter) to a′ and e′. If e′ is a variable, append LeftJoin(a′, b, κ, e′) and Project to the schemas of a and b. Otherwise the appended nodes remain and the next case applies to a.
+ Let m be 1 if a is Unit, XUnit or Values of at most one row, in member mode the capture count of a, otherwise its capacity. The case is _single_ if e contains no EXISTS and b is Values of at most one row, and _compact_ if m² ≥ 256. If compact, or single outside member mode with m > 1, bound a and let m be its capacity. For each row i < m append these nodes, setting each capacity immediately.
  + o = Capture(a, i) without κ, or a if m = 1. If compact its capacity is 2.
  + j = Join(o, b). Its capacity and count are 1 if single, and otherwise the bounded capacity of b if compact.
  + f, the filter of j by e with κ, and l = LeftJoin(o, f) without κ. Both have the capacity of j and, if compact, l has its count.
  + The Union of the previous rows and l.

== GRAPH <sec-plan-graph>

#rid("PLAN-17") Graph MUST create the slot of its name before its body.

+ Use one GraphScan per triple if the body has only nonempty BGPs, Values, Joins and Filters, with a BGP in the body and every Filter, and no Filter contains EXISTS or, for a variable name, BOUND or this name. Each Join follows both inputs in written order.
+ Otherwise let κ be the captured solution or Capture(Unit, 0). For each g in 0…C append σ = GraphSeed(κ, g, g), the body with σ as κ and with g, Graph of this body with σ as its κ, and the Union with the previous graphs.

== Property paths <sec-plan-paths>

#rid("PLAN-18") The planner MUST create the slots of both endpoints first. A #dfn[fixed chain] has
only IRIs, inverses and sequences. Its steps are its IRIs in traversal order.

+ This case is for a fixed chain without κ, of at least 3 steps, or 2 for _existence_ (an ASK of this Path alone), unless one variable is both endpoints. Append and reserve one Scan per step, with a new internal variable per intermediate position. From the last step but one down to the second (for existence, the first) replace its node by XFilter with SemiJoin of the next node and reserve it. For existence return the first node. Otherwise join each next node and Project to the start of the path and the end of the step.
+ Otherwise apply the rules below. In an ASK without κ reserve the result. Projections list endpoints by ascending number.

/ IRI: Scan, or XScan with κ. An inverse swaps the endpoints.
/ Sequence: Create an internal variable m. Lower the left path to m and the right path from m and reserve the left node. If κ is absent, the end is a variable other than the start and the right node is a PathMatch from m, give its PathReach the left node and the column of m as origins. Otherwise reserve the right node. Join and Project to the endpoints.
/ Alternative: Union of both.
/ Negated set: PathNegated of its IRIs.
/ Modifiers: Collapse directly nested modifiers around the operand x. The path is nullable if one is `*` or `?`, or x reaches one through inverses, alternatives and `+`. It repeats if one is `*` or `+`. The result is `+` if not nullable, `*` if nullable and repeating, otherwise `?`. A nullable path between equal constants without κ gives Unit. If only the end is constant, swap the endpoints and invert x. Create internal variables source and target, lower x between them, and reserve it. Append PathReach with a constant start as seed, reserved if both endpoints are constant or equal, then PathMatch.

== Grouping <sec-plan-group>

#rid("PLAN-19") Group over input n MUST lower as follows. SUM and AVG are #dfn[totals], MIN and MAX #dfn[extrema].

+ With a total or extremum the group is lexical, or folded if n is Values, g is absent, all aggregates are COUNT, totals or extrema without EXISTS and a total or extremum has an operand other than a variable of n whose cells are unbound or `xsd:integer` values of magnitude at most ⌊(2⁶³ − 1)/max(1, rows)⌋. A folded group only numbers the keys, then the outputs, and gives Values of the SPARQL result, with one row of folded parameters per group in order of first occurrence. SUM and AVG add the values to the integer zero in written row order. DISTINCT keeps the first of equal terms. MIN and MAX use the value order of #cite("ZKSPARQL-ANSWERS"). Of values that tie, MIN takes the first and MAX the last.
+ Drop blank node variables from the schema if `COUNT(DISTINCT *)` occurs. Number the keys, then the operands that are variables, and add missing ones at the end. Append Project if this changes the schema.
+ For each aggregate in order, take these steps for an operand that is not a variable, then number the output. Reuse the variables of an equal operand if both or neither aggregate is a total.
  + Create an internal variable x and compute the operand (@sec-plan-columns). For a total number `#error`. Bind x.
+ Append Group. If there are neither keys nor outputs append Unit. Then append Concat per GROUP_CONCAT in order. Its operand is a variable and its default separator a space.

A total has no value if its operand is unbound, an error or not numeric in some row, except that AVG is 0 if the operand is unbound or an error in every row.
MIN has no value if there is no row or its operand is unbound or an error in some row. MAX ignores such rows and has no value if none remains. GROUP_CONCAT has no value if its operand is neither an `xsd:string` nor language-tagged in some row.
Aggregates with an operand other than a variable are marked evaluated, and totals and extrema of a lexical group lexical.

== Ordering and templates <sec-plan-modifiers>

#rid("PLAN-20") A sort key of Ordered MUST be a variable, IRI or literal,
optionally within ABS, which sets the absolute flag. A constant creates its parameter. It has no column, like a variable outside the schema of the input. The schema of Ordered is the
projection or, without one, that of the input. After the keys create an index for the offset and one for any limit.
The order flag of Ordered is 1 for the outermost SELECT only.
Rows follow the canonical row order of #cite("ZKSPARQL-ANSWERS"), which compares the keys by value order in their directions and then ties by the schema of Ordered. A key without a value counts as unbound.

#rid("PLAN-21") A CONSTRUCT template MUST have at most 64 triples. Number its variables as columns
and its blank nodes from 1, by first use. An Ordered result takes the columns as schema. Any other gets a
Project to them. If the result had other variables and the template has no blank node, append Distinct.

= Expressions <sec-plan-expressions>

== Direct form and folding <sec-plan-folding>

#rid("PLAN-22") The #dfn[direct form] of an expression MUST use the operators of Table 4, codes 9–16 and these rules.

- A unary sign on a literal of datatype `xsd:integer`, `decimal`, `float` or `double`, or on such a signed literal, gives a constant computed by #rref("PLAN-25"). Canonical forms are those of the canonical mappings of #cite("XMLSCHEMA11-2"), but a decimal has a fractional digit. An invalid literal gives `#invalid` and is no signed literal.
- COALESCE associates rightwards and lowers its last argument first.
- IN has at most 16 members. If all are constants or signed literals, lower the left operand, then create 16 term parameters, padded by `"0"^^xsd:integer`, and an index with the number of members for InList. Otherwise use In.
- Another operation gives its specialisation (@sec-plan-domains). With variables it has no direct form.
- The direct predicate of a comparison with an exact tree is Arithmetic over direct Terms, without float and double constants.

#rid("PLAN-23") #dfn[Keyed evaluation] MUST follow SPARQL on the
comparison keys of #cite("ZK-TERM-ENCODINGS"), with the extended profile of ENC-3 and the XSD timezone grammar. Table 8 compares different terms. Keyed evaluation is undefined in these cases.

- An ordering (`<`, `<=`, `>` or `>=`) of two strings of key class `0x07`
- An ordering of two terms of which one is an `xsd:dateTimeStamp` or an _opaque_ literal (key class `0x7F`, no float or double)
- `=` of two literals of which one is an `xsd:dateTimeStamp` or opaque, unless both are the same `xsd:dateTimeStamp` term
- The effective boolean value of an opaque literal
- An exact tree with a float, a double, an opaque literal or a value v for which |v|·10¹⁸ is no integer below 2¹²⁵

An undefined operand makes its expression undefined, even beside an error or an operand that decides the result, unless IF or COALESCE does not reach it.
IN with an empty list is false, also for an error on the left.
Effective boolean values follow #cite("SPARQL12-QUERY") §17.2.3, with an error for invalid literals and language-tagged strings.
The second and third case do not apply to a comparison with an exact tree.
Dates and dateTimes compare by exact instant, those without a timezone as UTC.

*Table 8. Comparisons by the first applicable row*

#table(columns: (2.4fr, 1.6fr, 1fr),
  table.header([*Terms*], [*`=`*], [*Order*]),
  [An operand that is no literal], [false], [error],
  [Two numbers, two `xsd:boolean`, two dates, two dateTimes], [By value after the numeric promotion of SPARQL, `NaN` false], [As for `=`],
  [An invalid `xsd:string` (with U+0000, U+FFFE or U+FFFF) and another literal], [error], [error],
  [Two `xsd:string`], [false], [By code point],
  [A literal of key class `0x00` without language tag and another literal], [error], [error],
  [Others], [false], [error],
)

#rid("PLAN-24") #dfn[Folding] MUST replace each maximal subexpression without variables and nodes, other than a
Term, by a Term with a new `xsd:boolean` parameter, not in the folded list, if its keyed evaluation gives a boolean, and otherwise keep it. It
descends through And, Or and Not. Within Arithmetic it replaces
each maximal constant subtree by its first parameter, whose term becomes the value, an
`xsd:integer` if integral and otherwise an `xsd:decimal`. Folding sets the simplified flag.

== Public domains <sec-plan-domains>

#rid("PLAN-25") The #dfn[domain] of variables V at a node MUST be the first of these lists of tuples, or open.

- One tuple of unbound values, if the schema has no variable of V
- For Values, the tuples of its rows in order, with duplicates
- For a row operator that binds no variable of V and, if it is Project, retains V, the domain of the (left) input
- For Join and XJoin, the domain at the left input, else at the right, if no variable unbound in a tuple occurs in the other input

To #dfn[specialise] an expression over a domain, number its variables sorted by name and then `#error`, also without variables. Start with y = `#error`. For each tuple in order evaluate the expression by SPARQL to x, a folded parameter or
`#error`, and replace y by IF(And of Matches(v, value) over the variables sorted by name, x, y). A value is its parameter in the tuple, or `#error` if unbound.
Without variables the result is x.

Integer and decimal arithmetic is exact, but quotients are rounded to 18 fractional digits, half away from zero, as #cite("XPATH-FUNCTIONS-31") §4.2 permits. Floating-point overflow gives an infinity.
Numbers from arithmetic, numeric and date functions, STRLEN, totals and casts and booleans from casts are canonical, even if the type stays. Unary `+` returns its operand.
Use no extension of SPARQL §17.6, with these choices.

- Comparisons follow Table 8, also for `xsd:dateTimeStamp` as a dateTime. IN with an empty list is false as in #rref("PLAN-23").
- IRI of a relative reference without a base IRI, STRDT with `rdf:langString` or `rdf:dirLangString` and REPLACE with a pattern that matches the empty string are errors.
- Codes 40–48 use the value (`24:00:00` is midnight of the next day) and give an error for `xsd:dateTimeStamp`. TZ and the cast to `xsd:dateTime` keep the lexical form.
- Casts have the sources of SPARQL §17.5, and the cast to `xsd:string` also those of Definition 2 of #cite("ZKSPARQL-ANSWERS"), for which it returns the lexical form. A cast of any other term and of an invalid literal of a datatype in §17.5 is an error. From the sources of §17.5, the cast to `xsd:string` follows #cite("XPATH-FUNCTIONS-31") §19.1.1 from the value, with the digits of the canonical form for floats and doubles.
- Functions on strings and GROUP_CONCAT take the lexical form of any `xsd:string`, also of an invalid one.
- From the exact value of an `xsd:float` or `xsd:double`, the cast to `xsd:decimal` gives the closest decimal of at most 18 fractional digits, on ties the one closer to zero, and the cast to `xsd:integer` discards the fraction. The cast of an `xsd:double` to `xsd:float` follows Definition 2 of #cite("ZKSPARQL-ANSWERS").

#rid("PLAN-26") The #dfn[value form] of e at n MUST be its direct form in these cases.

- e contains EXISTS or the domain of its variables is open.
- A term is needed and e has a direct form.
- The keyed evaluation of the direct form is defined for every tuple and, for an exact tree, equals the SPARQL value.

Otherwise discard the parameters of the direct form, keep the variables that it numbered, also before a failure, and specialise e, or `!!e` where a boolean is needed.

== Computed columns <sec-plan-columns>

#rid("PLAN-27") To #dfn[bind] v to E at n, the planner MUST add the binding to n if n is a Compute that
binds no variable of E and otherwise append Compute. To #dfn[materialise] E is to bind it to a new internal
variable, whose Term replaces E. A signed literal is a constant only where a rule names it.

- A _number tree_ is a variable, IRI, literal, signed literal or `+ - * /` of number trees. A _keyless_ literal is a date, dateTime or dateTimeStamp of key class other than `0x03`, `0x04` and `0x08`, or a valid integer or decimal of class `0x7F`.
- N(e): And, Or or Not of N. A comparison, or IN with at most 16 members, over number trees with an arithmetic or keyless operand, an ordering of two variables or an IN with a variable member.
- T(e): `=` of two variables. An ordering of a variable and a constant. `=` or IN of a variable and constants, in IN also signed literals, one of them an `xsd:date`, `xsd:dateTime` or `xsd:dateTimeStamp` literal of any validity, a signed literal, or a valid literal of a numeric datatype that is no integer or decimal outside the range in Literal(e).
- K(e): a comparison or IN with an operand other than a variable, constant or signed literal. IF or COALESCE without EXISTS.

#rid("PLAN-28") These forms at n MUST have at least one variable, all in the schema of n, and an open domain. Their constants
are folded parameters.

/ Check(e): NumericPredicate(first variable of e, e as Compare, connectives, In and Calls 70–73).
/ Literal(e): LiteralComparison(v, v op literal) for a comparison of v and a literal, written with v on the left. The literal is an `xsd:string` in an ordering, or a valid integer or decimal. One of these holds: a Compute numbered at most n binds v, the string is longer than 30 bytes or contains U+0000, it is a string and Scalar requests the form, or the number without its decimal point, trailing zeros included, is outside −2¹²⁷…2¹²⁷ − 1.
/ Call(e): Check(e) if N(e). Otherwise a lexical operation on a variable whose other arguments are literals. Codes 50–57 and 70–75 also accept a second variable, STRDT an IRI and SUBSTR a signed integer literal, which gives its value. CONCAT has two arguments. A variable on the right of `-` or `/` uses the reversed code. IRI receives the base IRI as an added string, empty by default. REGEX and REPLACE take flags among `i`, `s`, `m`, `x` and `q` and a replacement without `$`.

Testing whether the domain of an expression is open numbers all its variables in text order. Without κ, testing a form numbers variables even if it does not exist, namely those of e in text order for a comparison, IN, a variable, an e with N(e) and, where a boolean is needed, IF or COALESCE. For an operation of Call they are a variable as first argument, then a second that the code accepts.

#rid("PLAN-29") To #dfn[compute] e the planner MUST use Call(e) or else Scalar(e), the first applicable step.

+ Materialise Literal(e), Call(e) or, for a comparison or IN of variables and constants and for a variable needed as a boolean, Check(e). Where a boolean is needed, first convert it. To #dfn[convert] a call that is not boolean, materialise it to x and use NumericPredicate(x, x).
+ Where a boolean is needed of IF or COALESCE with an open domain, compute, convert and materialise the term.
+ With an open domain, a comparison with K(e), an IN with K(e) or N(e), or an ordering of a variable and a literal of class byte 6 or key class `0x7F` gives NumericPredicate(first column, comparison), materialised. Its operands are Scalar terms. A constant or signed literal gives a folded parameter and a variable of n remains. A term that specialises to a parameter keeps it, which enters the folded list again. Others, and the literal of class byte 6 or key class `0x7F`, whose parameter is not folded, are materialised.
+ IF takes a boolean condition and Scalar terms. COALESCE takes Scalar terms, last first. And, Or and Not take Scalar booleans.
+ Otherwise use the value form.

If a step needs a direct form that does not exist, refuse the query, also while forming a leaf form.

== FILTER and BIND <sec-plan-filter>

#rid("PLAN-30") Without κ, the #dfn[leaf form] of e at n MUST be the first applicable of Literal(e), Call(e),
Scalar of an IF or COALESCE with an open domain, Check(e) for a variable and step 3 of #rref("PLAN-29") without its materialisation, all converted.
A variable that BindBoolean or a boolean call binds has none if only row operators and any Join or XJoin with it in one input alone follow up to n. An expression
that orders a variable supplied by Concat alone against another variable beneath And, Or and Not has none. An ordering of a constant and a variable
supplied by Concat and other operators uses Check(e).

To #dfn[prepare] e at n:

+ In a comparison or IN without N(e) and with κ or an open domain, materialise each operand, also beneath arithmetic, that applies a code of 76–87 to a variable. E is this Call for any domain of the variable. With κ, first number the variable and replace it as in #rref("PLAN-32").
+ Bind the leaf form of e to a new internal variable that replaces e. A Compare binds by BindBoolean without κ. In merged form, T(e) uses Check(e) instead.
+ Without a leaf form, prepare the operands of And, Or and Not in order.

#rid("PLAN-31") A filter of n by e MUST lower as follows.

+ Without κ and without EXISTS, if e has a leaf form, materialise it and append Filter with its variable and Project to the schema of n.
+ Otherwise prepare e to e′. If this adds columns, append Filter if e′ is a variable, or if κ is absent and e elementary, otherwise XFilter, then Project to the schema of n.
+ If no column was added, append Filter in base mode for an elementary e and otherwise XFilter.

Filter takes the value form. The predicate of XFilter uses P And, Or and Not down to each EXISTS and exact tree. And and Or that are not beneath Not also split down to each
_membership_, which is `=` or a nonempty IN of a variable and only IRIs and `xsd:string` literals. A membership of at most 16 constants whose variable is in n and not in κ gives
Membership with 16 parameters, padded by the first, and an index with the count. Other parts take the direct form with κ, except exact trees, and otherwise the value form.

#rid("PLAN-32") With κ, e MUST have a leaf form if and only if N(e), T(e) or K(e) holds and e has a variable. For each variable v sorted by name, number v and, if it is absent from n or present in κ,
append Extend(n, x, v, κ) with a new internal variable x and replace v by x. The form is Compare for `=` of two variables, Check(e) for N(e) or T(e), whose first argument stands for the v with the lowest number, and
otherwise Scalar(e) as a term. The rule does not apply to `=` of two variables if one has domains
of only IRIs and unbound values in n and κ, or both have domains there without literals of key class `0x7F` or datatype `xsd:dateTimeStamp`. This test numbers both variables in text order. If n or κ is a Substitute or a Capture without parent, its domain here is that of its input.
Refuse an exact tree that still reads a variable of κ.

#rid("PLAN-33") BIND of e to v at n MUST number v before it lowers e and refuse a v in the schema of n or κ. The first applicable case holds.

+ Without κ and with N(e), bind v to Check(e).
+ Without κ and without EXISTS, compute and bind e if it is a function call, IF, COALESCE, arithmetic or signed.
+ Otherwise: with κ, refuse an e that is a sign, `+`, `-`, `*` or `/` with variables. For an IF, COALESCE or arithmetic e without variables use its specialisation as a Term. Prepare any other e unless it is a variable.
  If the lowered form is a Term, append Extend with any κ. Otherwise append BindBoolean with any κ and the XFilter predicate of #rref("PLAN-31") without Membership, folded if e had an exact tree. The schema is that of n before preparation, and v.

= Capacities <sec-plan-capacities>

== Limits and profiles <sec-plan-buckets>

#rid("PLAN-34") The planner MUST round c up to C in {1, 2, 4}, q to Q in {4, 8, 16, 64, 128, 256} and r to R in {2, 4, 8, 16, 32, 64} and refuse larger limits. D is c·q for the given limits.

*Table 9. Opening profiles in UTF-8 bytes*

#table(columns: (1.5fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr),
  table.header([*Profile*], [*Resource*], [*Object*], [*Scalar*], [*Datatype*], [*Language*], [*Created*], [*Method*]),
  [`solid`], [64], [65], [32], [41], [1], [32], [32],
  [`long-objects`], [64], [137], [32], [41], [1], [32], [32],
  [`extended`], [128], [160], [32], [41], [1], [32], [128],
  [`wide`], [256], [256], [32], [256], [128], [32], [128],
  [`ecdsa-rdfc-2019`], [64], [65], [32], [53], [16], [32], [128],
)

`ecdsa-rdfc-2019` requires checks 0 and SHA-256 and takes a document limit in 1…16384 and a configuration limit in 1…1024 bytes.

== Member bounds <sec-plan-members>

#rid("PLAN-35") To #dfn[reserve] a node, the planner MUST compute its rows by Table 10 and reserve the inputs that the table visits. If
the rows are private and are at least D or exceed min(r, capacity), record the node with the maximum of its rows. If quad bounds are given and the plan has PathReach, then after #rref("PLAN-37") set D to their
sum and each qᵢ to its bound, restore the capacities, reserve the recorded nodes and apply #rref("PLAN-37") again.

*Table 10. Rows.* a and b are the rows of the visited inputs, private if an input is private. e is c for g = C, 0 for g ≥ c, otherwise qᵢ for
g = i, initially q, or D without g.

#table(columns: (1.4fr, 3fr),
  table.header([*Operator*], [*Rows*]),
  [Scan], [D, or 1 without variables, private],
  [GraphScan], [c for the selector `vcq:verifiedIssuers`. Otherwise D, plus c if the predicate is a variable or `vcq:verifiedIssuer`. Private],
  [XScan, PathNegated], [e, private],
  [Unit, XUnit, Capture, GraphSeed, Group without keys], [1],
  [Values], [Number of rows],
  [Group], [a, at most D if one Scan beneath Joins contains all keys],
  [Project, Distinct, Filter, Compute, Extend, Graph, Substitute], [a],
  [XFilter, BindBoolean, Minus], [a. Also visit the nodes of the predicate, which are never private here, or the right input],
  [Ordered, Slice, Concat], [min(a, limit), or the rows of the groups],
  [Union], [a + b],
  [PathMatch], [a, at most 2D if the endpoints are equal],
  [PathReach], [With a seed max(2e, 1). Otherwise, with s = min(a, 2e), s² for `+`, s² + 2e for `*` and a + 2e for `?`, at most 4e². Private],
  [Join, XJoin, LeftJoin], [#rref("PLAN-36")],
)

#rid("PLAN-36") An input of a join is _unique_ if it is a Scan and one Scan beneath the Joins and XJoins of the other input contains its variables.
Inputs are _disjoint_ if both are Scans with different constant predicates. The rows MUST be:

- Join: min(a, b) if both are unique, b if only the left is, a if only the right is and otherwise a·b. For disjoint inputs at most ⌊D/2⌋ if both are unique and otherwise ⌊D/2⌋·⌈D/2⌉.
- LeftJoin: a if the right is unique or b ≤ 1. Else a + b − 1 if the left is unique, for disjoint inputs at most D. Otherwise a·b, for disjoint inputs at most max(⌊D/2⌋·⌈D/2⌉, a).

A Join, XJoin or BindBoolean that depends, also through κ, on a GraphScan with selector `vcq:verifiedIssuers` instead has its capacity as rows, not private and without visiting its inputs, unless an Ordered or Concat has already been appended or, after lowering, the release record has order keys.

#rid("PLAN-37") Before completing the folded list the planner MUST reserve each Scan with a blank node variable, and afterwards in node order the input of each Ordered,
Concat, Distinct and Group and of each Filter or XFilter over Group or Concat, and for ASK with Ordered the result.

To #dfn[apply member bounds], first clear all scan counts. Let k = ⌈rows/D⌉ for each recorded node and d = D·k, or d = rows if the plan has PathReach. If
d > min(r, current capacity), set the capacity to the least power of two that is at least d and k as the _scan count_ of the node.
Then replace each Join by XJoin if it has a scan count and a capacity above those of its inputs, or if the product of the three capacities exceeds 2²⁰.
Refuse an Exists whose nodes differ in capacity or schema or are not as many as the capacity of its input.

== Row bounds and work limits <sec-plan-rows>

#rid("PLAN-38") Each row bound MUST be a value of R at most r and replaces the capacity of its node before
@sec-plan-members applies. Refuse bounds that change the capacity of an input of Exists or of a node enumerated in #rref("PLAN-16"). With row bounds, R in the
bytes is the capacity of the result node.

#rid("PLAN-39") The planner MUST refuse a plan above one of these capacity products.

- 2²⁰ for left·right·output of Join
- 2²⁰ for left·right of XJoin, Minus and a LeftJoin without condition and with a unique input (#rref("PLAN-36")), and for the input of an XFilter or BindBoolean times the node of each of its SemiJoins
- 2²⁰ for 64·output of each node named in the two items above
- 2²⁰ for output·(left·(right + 1) + output − 1) of another LeftJoin
- 2¹⁷ for the output of PathReach times the larger of the output and its steps
- 128 for the result of CONSTRUCT times the number of triples

== Read widths <sec-plan-widths>

#rid("PLAN-40") Every column MUST have three widths (object, datatype, language) in
UTF-8 bytes, the maximum of the profile widths and those of Table 11 over all its sources.
_Read widths_ raise datatype to 64 and language to 16. Refuse a width above 8192 of a Compute binding or total.

*Table 11. Widths.* The counted arguments are the first and, for codes 50–58 and 70–75, the second. A constant argument has at least the profile widths.
(o, d, l) are the maximum read widths of these arguments, o₁ and o₂ their object widths. Cells give exceptions to (o, d, l).

#table(columns: (1.7fr, 2.3fr),
  table.header([*Source*], [*Widths (object, datatype, language)*]),
  [Constant], [Bytes of the lexical form or IRI, the datatype IRI and the language tag],
  [Term, IF, COALESCE in Compute], [Read widths, raised to those of each term that can result],
  [Codes 9–17, 88 and 89], [Read widths of the profile],
  [ENCODE_FOR_URI, UCASE, LCASE], [Object 3o₁],
  [CONCAT, IRI], [Object o₁ + o₂, or o₁ + 1 + bytes of the base IRI],
  [REPLACE], [Object o₁ + (o₁ + 1)·bytes of the replacement],
  [DATATYPE, LANG], [Object max(o, d) or max(o, l)],
  [SHA384, SHA512], [Object max(o, 96) or max(o, 128)],
  [70, 71, 74; 72; 73, 75], [Object o + 3; o₁ + o₂ + 3; o],
  [83–85, 87; 76–82, 86], [Object max(o + 3, 328); o + 42],
  [STRDT, STRLANG], [Also datatype max(d, o₂), or language max(l, o₂)],
  [Lexical SUM, AVG], [Object o₁ + 3, otherwise the profile widths],
  [MIN, MAX, SAMPLE], [Those of the operand],
  [Extend], [Those of the slot in n and κ],
  [Concat], [Object (o₁ + separator bytes)·rows − separator bytes, where rows is that of a nonempty Values input and otherwise the input capacity. Refuse a product above 2³² − 44 − d − l],
)

Refuse a lexical operand, sort key or order key (@sec-plan-release) that can hold the name of a credential or issuer graph. Sources of such names are a selector variable, except of a Graph with g = C, a PathReach of `*` or `?` over g = C without seed and origins and, if the predicate can be `vcq:verifiedIssuer`, the subject of an XScan or PathNegated with g = C or of a GraphScan with a variable or `vcq:verifiedIssuers` as selector. A variable that Compute binds counts as holding such a name if any variable of its expression can.
Refuse a constant wider than (256, 256, 128) that can reach a read site with column 2³² − 1 (#rref("PLAN-45")).

#rid("PLAN-41") The planner MUST append to the folded list, in ascending order, each other term parameter that is a _marked constant_ or satisfies all three conditions.

- It belongs to Values, Extend, a seed of `*` or `?` or a Compute Term or branch.
- It is wider than (65, 41, 1), or than (65, 53, 16) for a lone Compute Term of class byte 6.
- Its value can reach an operand that a later node reads.

Values pass through each aggregate to its output. If a needed column is in the schema of a node but in that of none of its inputs, and the node does not bind it, all columns of the inputs count. An operand variable outside the input of the reading node reads nothing. Comparisons, connectives, IN, isNUMERIC, conditions, totals, extrema and lexical operations read their operands, unlike Ordered, Concat and Membership.

The condition of a Filter or LeftJoin #dfn[hides errors], and so do the operands of an And or Or that hides them. No other expression does. A constant read through IF or COALESCE is read as their result is. A #dfn[marked constant] is one of these.

- An invalid `xsd:string` or valid `xsd:dateTimeStamp` that is an operand of a comparison or IN. Operands of an ordering with an exact tree are exempt. Where the comparison or IN hides errors, operands of `=` with an exact tree are also exempt, and so is an invalid `xsd:string` that is an operand of `=` or IN directly, without IF or COALESCE.
- An invalid `xsd:string` read as an effective boolean value.

= Release record <sec-plan-release>

#rid("PLAN-42") The #dfn[release record] MUST contain a duplicate flag, a simplified flag, order keys, projected variables and
computed bindings. Its default is empty with both flags 0.

+ In a SELECT or CONSTRUCT without outermost Slice whose ORDER BY keys are all plain projected variables, remove OrderBy before lowering. For SELECT record each key as its position in the projection and a descending flag.
+ For SELECT set the duplicate flag if the outermost level has DISTINCT or REDUCED.
+ For SELECT without outermost Slice or Ordered find the longest run of consecutively numbered nodes that ends directly before the outermost Project, each the sole input of the next and an Extend or BindBoolean without κ and nodes in its predicate. Each target is projected and no order key. The variables it reads are projected and in its input.
+ Record the projection and the Table 3 bytes of a nonempty run in order, with original node numbers. Remove the run and its targets in later schemas, then adjust node numbers.

The computed bindings apply in order to each released row, before canonical row order and blank node labels.

= Canonical bytes <sec-plan-bytes>

#rid("PLAN-43") The plan bytes MUST be the concatenation of Table 12. They need not be decodable. Integers, lengths and item numbers are unsigned 32-bit
little-endian. Tags, flags and fields called byte take one byte. A list starts with its length, an optional field with a flag.
A slot is byte 0 and a variable, or 1 and a parameter.

*Table 12. Layout*

#table(columns: (1fr, 4fr),
  table.header([*Part*], [*Bytes*]),
  [Prefix], [ASCII `sparq.noir-query.plan`, byte 0],
  [Version], [Byte (#rref("PLAN-44"))],
  [Extension], [Version 18 only: capability word, number table digest for bit 16, case table digest for bit 8, folded list as [p, u length, canonical N-Triples (#cite("RDF12-N-TRIPLES")) term], scan counts by node as [n, u count], read sites as [n, u column, u object, u datatype, u language]],
  [Release], [Versions 7 and 18: f duplicate, f simplified, [u position, f descending], [v], [u length, Table 3 bytes]],
  [Mode], [Byte 2],
  [Capacities], [C, Q, R, then C quad capacities (each quad bound, default q, rounded as q and 4 for each unused credential position), then the seven widths of Table 9],
  [Suite], [For profile `ecdsa-rdfc-2019` this name, the document and configuration limits. For Poseidon2 `poseidon2-commitment`. The suite name unless `schnorr`. Names are ASCII without length],
  [Checks], [Integer 4 (maximum issuer tree depth), byte checks, integer 1 (status positions) if they include status],
  [Form], [Byte 0 for SELECT, 1 for ASK, 2 for CONSTRUCT. The latter adds the number of triples and for each position a byte (column 0, constant 1, blank node 2) and its number],
  [Parameters], [Result node, then a list of bytes, 0 for a term and 1 for an index],
  [Nodes], [List of capacity, byte order flag, [v] schema, byte tag and fields of Table 2],
  [Uniform], [Byte 1 if all capacities equal R and R ≠ r, otherwise nothing],
)

The number table digest is
`d5bfd129e8fcd6ea921f73933d94b928ed0396854b7ad644c66b8c2ad497a269` and the case table digest
`5e079b37d17399ae3e22b2ae1963c60c2e754f20e131c002c23fc2c84f71f38d`. They identify the exponents for rendering floating-point values and the full Unicode 17.0 case mappings with Final_Sigma and without language rules.

#rid("PLAN-44") The version MUST be 18 if the capability word is not 0, else 7 if the release record
differs from its default, else 6. The capability word is the sum of the bits of Table 13 for the contents of nodes and computed bindings.

*Table 13. Capability word*

#table(columns: (auto, 2.4fr, auto, 2.4fr),
  table.header([*Bit*], [*Content*], [*Bit*], [*Content*]),
  [1], [Call, Compute, specialisation, lexical Group or folded group formed in lowering, even if folding removes it], [64], [NumericPredicate],
  [2], [Folded list that is not empty], [128], [Evaluated aggregate],
  [4], [Lexical Compute binding or Group], [256], [Ordered],
  [8], [UCASE or LCASE], [512], [Concat],
  [16], [Compute binding whose operation has a code 70–87, or lexical total], [1024], [PathReach with origins],
  [32], [Lexical Group], [2048], [Scan count],
  [], [], [4096], [SUM or AVG],
)

#rid("PLAN-45") Read sites MUST follow node order. An Ordered, a Concat and a Filter or XFilter without κ that orders a column supplied by Concat alone have one site with column 2³² − 1
and the maximum read widths of the profile and of, respectively, the keys and the columns of the schema, the operand, or the operands of these orderings. A Compute has one site per
variable of its lexical bindings and a Group one per lexical operand, by ascending variable, with the input column and its read widths.

#rid("PLAN-46") The #dfn[plan hash] MUST be the unkeyed 32-byte #cite("BLAKE3") hash of the plan bytes.

= Example <sec-plan-example>

This non-normative example uses (c, q, r) = (1, 4, 2) and default inputs.

```
SELECT DISTINCT ?x WHERE { ?x <http://example.org/age> ?y FILTER(?y * 2 > 40) }
```

The nodes are Scan (0), Compute of a NumericPredicate (1), Filter (2), Project (3, 4) and Distinct (5).
Distinct reserves its input, so nodes 0 to 4 have capacity 4 and scan count 1. The capability word is 2119 and the length 492 bytes.

#{
  set text(size: 7.4pt)
  raw(block: true, "73706172712e6e6f69722d71756572792e706c616e00124708000002000000010000002f0000002232225e5e3c687474\n703a2f2f7777772e77332e6f72672f323030312f584d4c536368656d6123696e74656765723e02000000300000002234\n30225e5e3c687474703a2f2f7777772e77332e6f72672f323030312f584d4c536368656d6123696e74656765723e0500\n000000000000010000000100000001000000020000000100000003000000010000000400000001000000010000000100\n000001000000410000004000000010000000010000000000000000000000000002010000000400000002000000040000\n004000000041000000200000002900000001000000200000002000000004000000000005000000030000000000000600\n000004000000000200000000000000010000000900000000000100000000000100000004000000000300000000000000\n010000000200000008350000001400000000010000000200000007580200000000000100000001030748020000000000\n010000000001010000000100010200000001040000000003000000000000000100000002000000030100000000000200\n000004000000000200000000000000010000000402000000040000000001000000000000000403000000020000000001\n000000000000000504000000")
}

The plan hash is `128778bc091cd896b177c575fd1906f151e27e53a81d7ffd41867e36b7c94dbe`.


= Security considerations <sec-plan-security>

The plan bytes omit the terms of parameters outside the folded list, so a verifier binds the query and its parameters separately, as
#cite("ZKSPARQL-CIRCUIT") specifies.

= References <sec-plan-refs>

#references((
  ("BLAKE3", [J. O'Connor, J. Aumasson, S. Neves and Z. Wilcox-O'Hearn. #link("https://github.com/BLAKE3-team/BLAKE3-specs")[BLAKE3: one function, fast everywhere]. 2020.]),
  ("RDF12-N-TRIPLES", [W3C. #link("https://www.w3.org/TR/2026/WD-rdf12-n-triples-20261122/")[RDF 1.2 N-Triples]. W3C Working Draft, 22 November 2026.]),
  ("RFC2119", [S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[Key words for use in RFCs to Indicate Requirement Levels]. BCP 14, RFC 2119, March 1997.]),
  ("RFC8174", [B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words]. BCP 14, RFC 8174, May 2017.]),
  ("SPARQL12-QUERY", [W3C. #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.]),
  ("XMLSCHEMA11-2", [W3C. #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes]. W3C Recommendation, 5 April 2012.]),
  ("XPATH-FUNCTIONS-31", [W3C. #link("https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/")[XPath and XQuery Functions and Operators 3.1]. W3C Recommendation, 21 March 2017.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #link("../zk-term-encodings/")[RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs].]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #link("../zksparql-answers/")[SPARQL Query Answers over Verifiable Credentials].]),
  ("ZKSPARQL-CIRCUIT", [The sparq project. Informative. #link("../zksparql-circuit-method/")[Circuit Proof Method for SPARQL Query Answers].]),
  ("ZKSPARQL-IMPL", [The sparq project. Informative. #link("../zksparql-implementation-report/")[ZK-SPARQL Implementation Report].]),
))
