// Exact proof method (provisional): Groth16 proofs of SPARQL answers over columnar credentials.


#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Exact Proof Method for SPARQL Query Answers")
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

#let requirement(base, id) = context {
  if target() == "html" {
    let class = if base == "" { "req-ref" } else { "main-ref" }
    html.elem("a", attrs: (class: class, href: base + "#req-" + lower(id)))[#id]
  } else { text(id) }
}

#let rref = requirement.with("")
#let col = requirement.with("../zk-columnar-credentials/")
#let mreq = requirement.with("../zksparql-answers/")
#let enc = requirement.with("../zk-term-encodings/")

#let msec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-answers/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-ANSWERS") #raw("<" + name + ">")]
}

#let iri(s) = context {
  if target() == "html" { raw(s) } else { s.split(":").map(raw).join([#raw(":")#sym.zws]) }
}

#spec-head() <sec-exact-title>

#intro-section("abstract", "Abstract")[
  In hidden mode, a single Groth16 argument proves the requested checks and the exact ASK, SELECT or CONSTRUCT answer over selected whole columnar credentials.
] <sec-exact-abstract>

#sotd() <sec-exact-status>

No external audit covers this research prototype (`0cea3a9bb`). It targets suite `schnorr-poseidon2-columns-v3` and the six schema words of #cite("ZK-COLUMNAR-CREDENTIALS"), Table 3 (#col("COL-2")).

STABLE parts persist across profiles. They include the statement, public input derivation and holder key check. All other choices, including capacity, bounds, widths, refusals and tie-breaking, are PROVISIONAL and may change after this revision.

= Introduction <sec-exact-intro>

Notation follows #cite("ZKSPARQL-ANSWERS") (Main), #msec("sec-terminology") and Definitions 1–3 and 6. COL, ENC and SIG denote #cite("ZK-COLUMNAR-CREDENTIALS"), #cite("ZK-TERM-ENCODINGS") and #cite("ZK-SIGNATURE-ALGORITHMS").

COL defines page, cell, family and column opening. Let S=`maxCredentials`. The first `|C|` of S credential #dfn[slots] are #dfn[live].

== Conformance <sec-exact-conformance>

#rid("EXACT-1") Capitalized keywords follow BCP 14 (#cite("RFC2119"), #cite("RFC8174")). Each identifier’s MUST governs imperatives, steps and table rows until the next identifier or heading. Sentences beginning “The engine” describe `0cea3a9bb` and are informative. Conformance claims MUST identify the method IRI, parameters, policy, mode, checks, query forms and proof representation under #mreq("VCQ-MTH-9").

#table(columns: (20%,1fr),
  table.header([Role],[Required operations]),
  [Both],[Supports, EstablishKey, ResultKind, DecodeTrustList, statement and result encoding],
  [Holder H],[Order, GraphName, Commit, Prove and the column opening],
  [Verifier V],[Method Verify],
)

= Data model <sec-exact-data>

== Method declaration <sec-exact-declaration>

#rid("EXACT-2") For #iri("urn:sparq:vcq:method:exact-g16:v1"), ResultKind MUST return `exact` for `vcq:hidden` over whole `vcq:Columns` credentials and fail otherwise. Accept only `freshProof`, explicit or default (#mreq("VCQ-REQ-24")). Reject entries with `parameters.inProofHash`. Only the query answer conveys credential claims. Derive is inapplicable. Anyone can verify the noninteractive BN254 proof #cite("GROTH16") with x and the approved verifying key (VK).

#table(columns: (26%,1fr),
  table.header([#mreq("VCQ-MTH-5") items],[Provisions]),
  [1,2,4],[#rref("EXACT-2"), #rref("EXACT-44")],
  [3,11],[#rref("EXACT-9")–#rref("EXACT-16"), #rref("EXACT-29")–#rref("EXACT-39")],
  [5,6,15,16],[#rref("EXACT-19")–#rref("EXACT-21"), #rref("EXACT-26"), @sec-exact-security, @sec-exact-privacy],
  [7],[#rref("EXACT-4"), #rref("EXACT-21"), Appendices A–B],
  [8],[#rref("EXACT-22")–#rref("EXACT-24")],
  [9,10],[#rref("EXACT-3")–#rref("EXACT-8"), #rref("EXACT-17")–#rref("EXACT-20"), #rref("EXACT-25")–#rref("EXACT-27")],
  [12–14],[#rref("EXACT-37"), #rref("EXACT-40")–#rref("EXACT-42"), #rref("EXACT-28"), #rref("EXACT-17")],
  [17],[#rref("EXACT-4"), #rref("EXACT-6"), #rref("EXACT-12"), #rref("EXACT-18"), #rref("EXACT-27")],
)

== Proof method entry <sec-exact-entry>

#rid("EXACT-3") The entry MUST carry #rref("EXACT-2")'s method, `verificationKey` (32-byte SHA-256 of the compressed unprepared VK) and exactly these `parameters`.

#table(columns: (32%,1fr),
  table.header([Member],[Required value]),
  [`profile`],[`algebra-bn254-v12`],
  [`schema`],[T is #iri("https://licensing.example/vocab#DrivingLicence").],
  [`columnSchema`],[Array of eight integers, the ASCII bytes of one #dfn[schema word] from COL Table 3. A #dfn[wide] schema word is any except `LICENCE3`.],
  [`allowedTypes`],[`[T]`],
  [`maxCredentials`],[Integer S (1–4)],
  [`minCredentials`],[Integer minimum (0–S) under #rref("EXACT-9")],
)

The linkable method (Appendix B) requires `LICENCE3`. The profiles `algebra-64-bn254-v5`, `algebra-bn254-v10` and `algebra-bn254-v11` and the method IRI #iri("urn:sparq:vcq:method:exact-g16-linkable:v1") are reserved. Implementations MUST refuse them.

== Limits and encodings <sec-exact-limits>

#rid("EXACT-4") Implementations MUST apply Main validation, byte encoding, Digest (h), canonicalization and local pins for #iri("https://w3id.org/sparq/vcq/v1") and #iri("https://www.w3.org/ns/credentials/v2"). Check sizes first. Fetch no contexts or lists during processing. Additional credential contexts and parser limits remain PROVISIONAL (#col("COL-20")).

#table(columns: (27%,1fr),
  table.header([Notation],[Encoding]),
  [`u8,u16,u32,u64`],[Unsigned big-endian integers],
  [Strings],[UTF-8],
  [‖],[Byte concatenation],
  [Framing],[`frame(t)=u64(byteLength(t))‖t`],
  [SHA],[SHA-256 #cite("FIPS180-4")],
  [P],[#enc("ENC-9") over BN254's scalar field of order r],
  [#dfn[word]],[One field element in 32 big-endian bytes],
  [`split(x)`],[`(x_hi,x_lo)` gives the two 16-byte halves as unsigned big-endian integers. Never reduce a digest modulo r.],
  [Boolean word or byte],[0 or 1],
  [G,L],[Baby Jubjub generator and order under SIG],
)

ENC #link("../zk-term-encodings/#tab-domains")[Table 4] registers the labels (#enc("ENC-11")). Each label prefixes SHA input with eight ASCII bytes or supplies their big-endian integer as P’s first argument. #rref("EXACT-18") and #rref("EXACT-28") use separate longer prefixes.

#table(columns: (28%,1fr),
  table.header([Input],[Limits]),
  [QR],[65,536 bytes overall, 16,384 for Q, nonempty domain, fresh unpredictable nonzero 32-byte challenge],
  [Inclusive window],[UTC whole seconds (`Z`), Unix times `0≤from<until≤253402300799`],
  [Dataset],[S times the schema capacity in credential triples before merging, their named copies and S issuer triples],
  [`maxResultSize`],[Positive u32 counting ASK once, SELECT occurrences or distinct CONSTRUCT triples],
  [Result],[16 variables per schema and result, 256 released rows or triples, five released blanks],
  [Canonicalization (QR, credential, CONSTRUCT)],[262,144/524,288/131,072 bytes each way, 256 quads, 4,000 Hash N-Degree Quads calls and 20,000 permutation steps each],
  [`maxPresentationBytes`],[Preflight this positive u32 with a zero commitment, dummy proof and any list. Use an empty SELECT with the actual header for SELECT and a false ASK for ASK and CONSTRUCT. Recheck AP against both this limit and 1,048,576 bytes.],
)

== Issuer policy and check inputs <sec-exact-policy>

#rid("EXACT-5") Implementations MUST accept only `IssuerKeys` and `TrustListReference` (Main Table 2). Require 1–16 resolved rows in stored order without sorting or deduplication. Ordering remains PROVISIONAL for unordered Main arrays and requirements with several keys.

#table(columns: (26%,1fr),
  table.header([Field],[Requirement]),
  [Mechanism],[`securingMechanism:["Columns"]`, suite from #col("COL-2") and the entry's `columnSchema` for every row],
  [Absolute IRIs],[Repeatable issuer of at most 256 bytes, unique verification method],
  [Key],[Require one canonical nonidentity prime-order SIG-6 Multikey per requirement with the issuer as controller. Verification methods may share a key.],
)

#rid("EXACT-6") DecodeTrustList MUST return Columns authorizations in row order.

+ Require one absolute `http://` or `https://` IRI with nonempty authority excluding `@`. Check the SHA pin against ≤65,536 preloaded bytes.
+ Parse a compact JSON array of four-string rows `[suite,issuer,verificationMethod,publicKeyMultibase]`. Apply #rref("EXACT-5") and require identical reserialization. Include those bytes as `trustListContent` only for this policy.

#rid("EXACT-7") Implementations MUST validate optional inputs.

#table(columns: (29%,18%,1fr),
  table.header([Input],[If absent],[If present]),
  [`validityTime`, `earliestCreated`],[Unchecked],[Use independent signed Unix milliseconds, UTC years 0001–9999 with `Z` and three fractional digits only for nonzero milliseconds.],
  [`holderBinding`],[None],[`{}` covers all. Otherwise membership ignores order and repeats among 1–16 issuer IRIs. #rref("EXACT-40") hashes the supplied sequence.],
  [`statusPolicy`],[Disabled],[Preserve 1–16 distinct snapshot digests in supplied order as canonical words below r. Default `allowMissingStatus` to false.],
  [`inputCommitment`],[Fresh],[Decode under #rref("EXACT-28").],
)

= Algorithms <sec-exact-algorithms>

== Supports <sec-exact-supports>

#rid("EXACT-8") Supports MUST accept only jointly supported entries, modes, policies, limits, checks and compiled queries. Before wallet access H MUST confirm support, validate the artifact (#rref("EXACT-19")), match the authenticated peer origin to the domain and obtain consent to an ordered selection of wallet entries valid for either answer. Integration with Main history and Create 11 and 14 remains PROVISIONAL.

== Compile the query <sec-exact-compile>

#rid("EXACT-9") Implementations MUST compile Q with S and `maxResultSize` under Main Definition 2 and SPARQL 1.2 simple entailment #cite("SPARQL12-QUERY"). The engine uses `sparq-spargebra` 0.4.8.

+ Allow only ASK, CONSTRUCT and SELECT without dataset clauses. After stripping Slice, Distinct and Reduced, require Project for SELECT. Try #rref("EXACT-10") first, then the algebra of #rref("EXACT-11")–#rref("EXACT-15") preserving path sequences. Reject SERVICE, triple terms and unlisted forms.
+ Require `minCredentials≥1` if the program (including aliases and nested queries) contains OPTIONAL, MINUS, grouping (even implicit aggregation), Slice or negation, or if a value expression uses EXISTS, IF (even folded), AND or OR. A direct positive EXISTS filter alone permits zero.
+ Reject variable-predicate scans (including negated property sets) anywhere alongside `< <= > >=`, ORDER BY, MIN or MAX.
+ Before setup, evaluate programs lacking both GRAPH and page reads on empty input. Refuse unrepresentable results. With a wide schema word, both parties can replace such a SELECT query by a VALUES table of its result. V then compares R with its own evaluation of Q.

#rid("EXACT-10") Specialized ASK MUST match after removing an optional Project then an optional top Filter.

#table(columns: (18%,1fr),
  table.header([Case],[Rule]),
  [Scope],[Peel GRAPH wrappers around GRAPH. Reject shared outer graph variables. The innermost GRAPH sets the #dfn[scan scope] unless a peeled IRI other than `vcq:verifiedIssuers` forces an empty scope.],
  [Any triple],[Match one default-graph triple pattern with three distinct variables, or a path between two distinct variables in which every alternative is a negated property set that omits at least one of `rdf:type`, `cred:issuer` and `cred:credentialSubject`. Every credential has a match. Set cutoff 10101 and issuerOnly.],
  [Credential subject age],[Match, in this order, `?c rdf:type cred:VerifiableCredential`, `?c cred:credentialSubject ?s`, `?s schema:birthDate ?d` and the filter `?d <= literal`, with distinct variables in the default graph. Require `S=minCredentials=1`, `validityTime`, `statusPolicy` with `allowMissingStatus` false and `holderBinding` equal to `{}`. Otherwise use the algebra.],
  [Issuer],[Use `GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer O }`. O is the required issuer IRI or a variable distinct from g. Alone, it excludes filters, allows a graph variable distinct from g and O and uses cutoff 10101. Set issuerOnly unless forced empty.],
  [Date],[Match `?s <https://schema.org/birthDate> ?d` with distinct variables and exactly one outer or inner `?d <= literal` filter. Convert the timezone-free #col("COL-12") date to cutoff YYYYMMDD.],
  [Date scope],[Use the default graph, an empty scope for GRAPH IRIs or named graphs for distinct `?g`. Only `GRAPH ?g` may join the fixed issuer pattern on g in either order. Keep O distinct from s,d.],
  [Eligibility],[The scope is nonempty and any issuer restriction matches.],
  [Answer],[For Credential subject age, require a nonzero subject date (#col("COL-48")) and return `subject date≤cutoff`. Otherwise return true exactly when an eligible live slot satisfies `issuerOnly` or contains a date code with `0<code≤cutoff`.],
)

#note[In the Date case any qualifying birth date in the graph suffices, even with holder binding. The Credential subject age case or an algebra join restricts the date to a subject (#col("COL-36")).]

#rid("EXACT-11") Compilers MUST derive the tree locally. Record operands, ordered input/output schemas, bounds, multiplicity, graph, projection and ascending scope and page sets. Distinct and Slice inherit projection, which defaults to schema order. Number variables from zero at first encounter. Pattern blanks act as variables in a separate namespace. Synthetic variables are fresh. Index #col("COL-9") parameters separately from zero per constant occurrence. Reject unencodable terms and duplicate headers or projections.

#table(columns: (27%,1fr),
  table.header([Operator],[Visit order]),
  [Patterns],[Parser order (subject, predicate, object), left-to-right joins],
  [VALUES],[Header, bound cells rowwise],
  [Binary operators],[Left child, right child, condition],
  [Paths],[Subject, object, expansion (inverse swaps endpoints)],
  [Alternative],[Left, right],
  [Sequence],[Intermediate, left, right],
  [Negated set],[Predicate, exclusions],
  [Closure],[Endpoints, uncorrelated edge],
  [GRAPH],[Name, body],
  [Project],[Record the variable list before the child. Clear outer bindings. Reject any outer variable in the projection or its child.],
  [Filter],[Child, test],
  [Extend],[Child, target (new to child and outer scope), expression],
  [Order],[Child, keys],
  [Group],[Child, grouping variables, each aggregate output then its operand],
  [Construct],[Child, template in component order with separate blank indices],
)

Visit expressions left to right, adding child schemas to the outer scope. For EXISTS or NOT EXISTS filtering two joined scans, visit the basic graph pattern’s in-scope variables first. If none occurs only on the right, move the filter to the left scan and retain the original join’s charge.

Derive the access plan solely from QR (#col("COL-30"), #mreq("VCQ-DAT-4")). Combine every node’s page set, including nested expressions, with the #col("COL-13") fields for requested checks. Include page 0 where #col("COL-36") or #col("COL-37") requires it.

#table(columns: (35%,1fr),
  table.header([Scan],[Sufficient data]),
  [Fixed GRAPH],[Read only the issuer graph (#mreq("VCQ-DAT-3")).],
  [Constant predicate of pages 1–10],[Read that page for all matching triples (#col("COL-26")).],
  [`INDEXED3`, default graph, other constant predicate],[Read its group in directory 1 (#col("COL-53")).],
  [`INDEXED3`, default graph, variable predicate and constant subject],[Read its group in directory 0 (#col("COL-53")).],
  [Other algebra scans],[Read page 0 for all triples.],
  [#rref("EXACT-10") Date case],[Read the date column. Its codes suffice because the subject is unconstrained.],
)

#rid("EXACT-12") Compilation MUST reject excess using saturating nonnegative integer arithmetic. Charge each node its bound plus extras. The capacity c of a scan is that of its page, or 8 for a directory group.

#table(columns: (28%,1fr),
  table.header([Quantity],[Limit or notation]),
  [Nodes],[96 including rewrites],
  [Rows],[8,192 potential occurrences per node],
  [Parameters],[256],
  [Work],[100,000 units],
  [Merge],[`c²S(S−1)/2≤100,000` for each default-graph read of page 0],
  [a,b],[Child bounds],
  [w,c],[Output width, page capacity],
  [n],[Expression bound (normally a)],
)

#table(columns: (34%,26%,1fr),
  table.header([Operator],[Bound],[Extra work]),
  [Scan (default, variable GRAPH, fixed GRAPH)],[cS, max(c,S), S],[0],
  [Basic graph pattern],[≥S],[0],
  [VALUES],[Row count],[0],
  [Join, OPTIONAL, UNION, MINUS],[ab, ab+a, a+b, a],[MINUS adds ab. OPTIONAL tests use n=ab.],
  [Unary operators],[a],[Order adds 16a² per key and DISTINCT ⌊a²·max(w,1)/2⌋.],
  [Slice that omits rows],[a],[Add a plus the number of rows kept if only the row count matters (#rref("EXACT-47")). Otherwise add `(1+q)` times a² (times a for LIMIT 1 without OFFSET), with q the 0, 5 or 14 #col("COL-49") key words compared.],
  [GRAPH (fixed, variable)],[a, (S+1)a],[Scale child work likewise.],
  [Group],[b=1 without keys, otherwise b=a],[Add ab, a² per DISTINCT and per aggregate ab times 1, or 8 for SAMPLE, 32 for MIN and MAX (96 with quantity keys) or 129+8a for GROUP_CONCAT.],
  [Construct (t≤32 triples)],[at≤256],[Add 4a²t over Slice and apply DISTINCT.],
  [Release (root bound a)],[ASK (J=0), otherwise `J=min(maxResultSize,a)≤256` (#rref("EXACT-4"))],[aJ·max(w,1)],
  [Expression, test, IN item, ordered comparison, binary arithmetic],[n],[max(n,1), n, n, 40n, 24n],
  [EXISTS],[n],[Multiply nested work by max(n,1).],
)

#rid("EXACT-13") Compilers MUST restrict expressions to these forms. Fold literal boolean IF and decisive left AND/OR tests. Skipped branches allocate no parameters.

#table(columns: (24%,1fr),
  table.header([Form],[Operands and operators]),
  [Terms],[Variables, IRIs, literals, tests as values],
  [Tests],[Effective boolean value (EBV), BOUND(variable), sameTerm, comparisons, IN and NOT IN (≤32 alternatives), NOT, AND, OR, EXISTS and NOT EXISTS],
  [Conditional],[IF, COALESCE (an error without arguments)],
  [Arithmetic],[`+ - * /` and unary signs. Compile `−x` as `0−x` (integer zero).],
)

#table(columns: (23%,13%,1fr),
  table.header([Extra work],[Arity],[Functions]),
  [n],[1],[isIRI, isBlank, isLiteral, isNumeric],
  [32n],[1],[ABS, ROUND, FLOOR, CEIL, YEAR, MONTH, DAY, HOURS, MINUTES, SECONDS, TZ, TIMEZONE, xsd:integer, xsd:boolean],
  [128n·arity],[1],[STRLEN, LCASE, UCASE, STR, LANG, DATATYPE],
  [128n·arity],[2],[CONTAINS, STRSTARTS, STRENDS, STRBEFORE, STRAFTER],
  [128n·arity],[2–3, 1–8],[SUBSTR, CONCAT],
  [256n],[1, 2],[ENCODE_FOR_URI, LANGMATCHES],
  [256n],[2],[Lower REGEX to containment, prefix (`^`) or suffix (`$`) with a simple literal needle of ≤12 ASCII alphanumerics, spaces, underscores or hyphens.],
  [96n],[3],[REPLACE takes single-character literal matches and replacements from that alphabet.],
  [Special],[2],[STRLANG encodes a valid constant tag of ≤12 bytes as an empty tagged literal parameter.],
  [Special],[2],[Fold STRDT on a simple literal and constant datatype IRI excluding rdf:langString.],
  [Special],[1],[Fold IRI and SHA256/384/512 on simple literals. IRI requires an absolute IRI. Hash functions return lowercase hexadecimal.],
)

#table(columns: (41%,1fr),
  table.header([Direct operand],[Excluded inputs]),
  [Arithmetic, EBV, IN, value comparisons],[Family 9 literals (also 8 and 11 for ordering)],
  [Ordinary calls except isIRI, isBlank, isLiteral],[Family 9 literals],
  [Ordinary calls except type tests and DATATYPE],[Family 8/11 literals],
  [Casts],[Strings],
  [Case conversion],[Non-ASCII literals],
  [STR],[All constants except simple or tagged text and IRIs within 12 bytes],
  [ORDER BY constants],[IRIs over 30 bytes and families 8,9,11,14],
)

With DISTINCT or REDUCED, limit order keys to projected variables (#mreq("VCQ-REQ-25")). Subqueries also permit parameters.

#rid("EXACT-14") Admission MUST reject Q if domain analysis fails. Take the union of possible types and the maximum widths through VALUES, branches, joins, aliases and correlated scopes. Filters never narrow domains. Start scans from the limits Obtain enforces at import (#col("COL-40"), COL Table 3).

Let U=10¹⁸. Reject numeric domains whose scaled magnitude exceeds 2¹²⁵−1 or whose written scale exceeds 18. Signed inputs start at (2⁹⁶−1,18) for `LICENCE3` and (2¹²³−1,18) for a wide schema word.

#table(columns: (49%,1fr),
  table.header([Operation on (a,i),(b,j)],[Bound]),
  [Addition, subtraction],[(a+b,max(i,j))],
  [Multiplication],[(min(a⌈b/U⌉,b⌈a/U⌉),i+j)],
  [Division],[(a·10ʲ,18)],
  [ABS, unary plus],[(a,i)],
  [ROUND, CEIL, FLOOR],[(⌈a/U⌉·U,0)],
  [Numeric and boolean casts],[(max(a,U),0)],
  [Time components],[(9999U,0)],
  [STRLEN],[(12U,0)],
  [COUNT],[(nU,0)],
  [SUM],[(na,i)],
  [AVG],[(a,18) after checking (na,i) and n≤8,192],
)

The #dfn[integer range] is −2⁶³ to 2⁶³−1. Intermediate integer sums of SUM and AVG stay within it. An #dfn[overflow double] (#rref("EXACT-32")) can be an operand of at most 31 further additions or subtractions and of comparisons whose integral peers have magnitude at most 2⁵³. Reject any other use.

#table(columns: (24%,1fr),
  table.header([Domain],[Rule]),
  [Text],[Require short inputs and outputs (≤12 UTF-8 bytes each for text and tag, no opaque values). Case conversion requires ASCII. STR excludes typed inputs and takes max(text,IRI). URI encoding triples lengths. Casts exclude strings and opaque values.],
  [CONCAT],[Sum lengths.],
  [GROUP_CONCAT],[Exclude typed and IRI inputs. Require separator≤12 and `n·text+max(n−1,0)·separator≤12` bytes.],
  [Order],[Require short text and exclude durations. Sorting and extrema require IRIs ≤30 bytes, except subjects of `NUMERIC4` scans with #col("COL-49") subject keys. MIN and MAX forbid possible blanks.],
)

#rid("EXACT-15") Compilation MUST preserve path nullability (permission for zero length).

#table(columns: (25%,1fr,26%),
  table.header([Path],[Operation],[Nullable]),
  [Named step],[Scan],[No],
  [Negated set],[Scan page 0, charge a per exclusion, hide the predicate and deduplicate endpoints.],[No],
  [Inverse],[Endpoint swap],[As child],
  [Alternative],[Bag union],[Either child],
  [Sequence],[Join hiding a fresh intermediate],[Both children],
  [`+`],[Closure],[As child],
  [`*`, `?`],[Closure with zero length],[Yes],
)

Compile `+` over a `?` or `*` path as `*`. Reject other nullable children of `+` and nullable repetitions with outer endpoints. Let e be the edge bound and c the schema capacity inside GRAPH, or S times that capacity otherwise. A zero-length path between variables requires page 0 outside fixed GRAPH.

#table(columns: (30%,16%,1fr,1fr),
  table.header([Endpoints],[Limit],[Bound (zero length adds)],[Extra work (zero length adds)]),
  [One constant or parameter],[e≤32],[e (1)],[e²(e+2), or 2e² for `?` (0)],
  [Both variable],[e≤8],[256 for 16 vertices, or 16 for a repeated variable (2c+1)],[320e+4096 (2c²)],
)

#rid("EXACT-16") Key reuse MUST preserve shape. Recheck admission for every request.

#table(columns: (24%,1fr),
  table.header([Shape test],[Fields]),
  [Required],[S, hidden mode, holder/status/SELECT presence, ordering, output indices, J, parameter count],
  [Program],[Schema word and shared specialized shape, or full indexed tree including pages, UNDEF positions, directions, separators and cuts],
  [Ignored],[Names, spelling, parameter values, minimum-selection flag],
)

== Order and schema-specific results <sec-exact-order>

#rid("EXACT-46") Admission MUST establish one total order of rows wherever an ordered result, a Slice or an inline GROUP_CONCAT depends on row positions. Compare ORDER BY keys first and then the #dfn[encounter order], which only these cases define.

#table(columns: (37%,1fr),
  table.header([Rows],[Encounter order]),
  [At most one row],[Trivial],
  [VALUES table],[Table position, preserved by FILTER, Project, Extend and DISTINCT],
  [`NUMERIC4` default-graph scan of page 2, 6 or 7],[Quantity key, then subject key unless a sort key is the subject],
  [Complete SELECT result of one default-graph scan, projecting its object and otherwise only a subject that is a sort key],[Unbound, then IRIs by code points, then literals. Canonical `xsd:integer` literals in 0…2³⁰−1 come last, by value. Compare other literals by N-Triples spelling. V compares the released terms.],
  [Every projected column is a sort key holding only IRIs, plain strings or unbound],[None needed. Tied rows are identical.],
)

Refuse all other cases. DISTINCT keeps the least position of each distinct row. For a complete SELECT result whose ORDER BY has the single projected variable as its key, both parties can prove the unordered result and sort R themselves.

#rid("EXACT-47") A Slice that can omit rows and whose choice of rows is observable MUST satisfy both conditions.

+ #rref("EXACT-46") defines the total order of its input.
+ Its input is a VALUES table, or at least one ORDER BY key of the same query level depends on a subject, predicate or object of a credential row that the query does not fix to a single value.

A Slice whose consumer observes only the number of remaining rows, or whether one exists, needs neither condition.

SAMPLE returns the first eligible row of a VALUES table. Elsewhere admit SAMPLE only when each group has at most one possible value, because it has at most one row or the operand is constant or a grouping key. Apply the same rule to GROUP_CONCAT, for which a VALUES table supplies the order.

#rid("EXACT-48") With a wide schema word, compilation MUST also accept these SELECT queries. Each projects one variable bound by BIND or SELECT to the listed expression over `?x`, the object variable of a single default-graph triple pattern with variable subject and constant predicate. Page 5 has predicate `schema:name`. Strings `s` have at most 128 bytes.

#table(columns: (17%,1fr,33%),
  table.header([Schema word],[Expression],[Released cell]),
  [Any wide],[STR(?x) on IRIs. On page 5: ENCODE_FOR_URI(?x), STRLANG(?x,s) and CONCAT of ?x once with constants of at most 128 bytes in total],[Identity of the unique `?x` that yields the result],
  [`NUMERIC4`],[`?x * ?x`, or `?x` times a finite `xsd:double` constant, on pages 2, 6 and 7],[Three words: result family (15 for any `xsd:double`), least and greatest signed scaled operand (magnitude for `?x * ?x`) that yields the result],
  [`TEXTMAP1`, page 5],[UCASE, LCASE, STRLEN, IRI without BASE, casts to `xsd:integer`, `xsd:boolean`, `xsd:decimal`, `xsd:double`, `xsd:float` and `xsd:dateTime`],[View entry of the result (#col("COL-51"))],
  [`TEXTMAP1`, page 5],[STRSTARTS, STRENDS, CONTAINS and LANGMATCHES with `s`, REGEX with a literal pattern optionally anchored by one `^` or `$`, REGEX of one ASCII letter except i, k and s, optionally followed by `+`, with flag `i`],[Boolean word],
  [`TEXTMAP1`, page 5],[STRBEFORE(?x,s), STRAFTER(?x,s), SUBSTR(?x,1,n), REPLACE of one ASCII alphanumeric by one ASCII character except `$` and `\`],[`P(TXTRES01,b)`, where b lists the five words of the result under #col("COL-51") view 11 for STRAFTER and view 10 otherwise],
  [`IRIPATH2`, page 5],[IRI(?x) with a BASE of at most 256 bytes. A BASE without an authority has at most one `/`, at the start of its path.],[Candidate words defined below],
)

For `IRIPATH2`, derive one prefix of the BASE per selector of #col("COL-52"): empty (1), through the scheme's colon (2), through the path (3), through the query (4), scheme and authority (5) and the base directory after u parent steps (6+u, 0≤u≤43). Column 2 serves a BASE with authority, column 1 another BASE whose path starts with `/` and column 0 the rest. The last two use selectors 1–4 only. Keep the first occurrence of each distinct prefix in selector order. The candidate words are one word for an unbound result (1 if unbound, else 0), then for each kept prefix the #col("COL-52") suffix word of the remainder of the result, or zero if the prefix does not match. The relation requires the signed suffix to equal the word selected by the signed selector.

== Proof representation <sec-exact-proof>

#rid("EXACT-17") Implementations MUST use checked arkworks 0.6.0 compression. Verify ranges, curve, subgroup, complete consumption and identical re-encoding. Subscripts identify groups.

#table(columns: (28%,1fr),
  table.header([Object],[Encoding]),
  [BN254 point],[Little-endian x (32 bytes per component, c0 first)],
  [Last byte, bits 7,6],[`y>−y` (compare c1 first), infinity (zero x and sign). Reject if both bits are set.],
  [Vector prefix],[Little-endian 64-bit element count],
  [`proof.proofValue` (#mreq("VCQ-DOC-8"))],[Encode nonidentity points `π_A,π_B,π_C` in G1, G2 and G1 respectively (32+64+32=128 bytes).],
  [Unprepared VK],[α₁,β₂,γ₂,δ₂, vector IC (two G1 points for 1 and the public input u of #rref("EXACT-42")). Require nonzero γ₂ and `IC[1]`. Prepare pairings locally.],
)

== Setup and EstablishKey <sec-exact-key>

#rid("EXACT-18") Setup MUST compile local rank-one constraints for the relation using `LibsnarkReduction` on v variables (1, u, private assignments). Append two rows selecting 1,u in A alone. Zero-pad and interpolate A,B,C columns over the arkworks general domain of size N for constraints+2. Sample independent cryptographic secrets α,β,γ,δ,τ with τ outside that domain. At τ compute aᵢ,bᵢ,cᵢ, `Z=τ^N−1` and `tᵢ=βaᵢ+αbᵢ+cᵢ`. Destroy secrets.

A profile fixes the relation but not its constraint matrices, which depend on the compiler revision. Each party compiles them locally. The #dfn[matrix digest] `SHA("sparq/exact-g16/matrices/v1"‖u64(v)‖u64(N)‖matrices)` identifies them, with A, B and C in arkworks 0.6.0 compressed encoding. Parties can compare it before using an artifact.

#table(columns: (28%,1fr),
  table.header([Artifact order],[Encoding with `[x]ⱼ` denoting generator multiplication]),
  [Header],[`u8(S)‖u8(holderPresent)‖u8(flags)` #linebreak() `‖u16(queryBytes)‖u16(limit)‖query`. Use template source and limit max(1,J) for algebra (#rref("EXACT-12")). Set length and limit to zero for specialization. `flags` adds 1 for status, 2 for the linkable method, 8 for the Credential subject age case and 0, 4, 16, 32, 64 or 80 for the schema words in COL Table 3 order.],
  [Proving key],[VK (`ICᵢ=[tᵢ/γ]₁` for i=0,1), β₁,δ₁],
  [Query vectors],[`A₁=[aᵢ]₁,B₁=[bᵢ]₁,B₂=[bᵢ]₂` (length v each), `H₁=[τ^j·Z/δ]₁` (j=0…N−2), `L₁=[tᵢ/δ]₁` (i=2…v−1)],
  [Auxiliary],[Vector `Tᵢ=[τ^i]₁` (i=0…N), `D=[τ]₂,E=[τ^N]₂`],
)

#rid("EXACT-19") Importers MUST cap artifacts at 128 MiB before hashing, round-trip all bytes, check lengths, refuse undefined flags and recompile nonempty templates as algebra at header bounds. For each batched equation draw a fresh vector z of independent uniform 128-bit coefficients. Use it on both sides. Angle brackets denote linear combinations.

#table(columns: (22%,1fr),
  table.header([Check],[Identities for generators g, g₂ and pairing e]),
  [Powers],[`T₀=g,T₁≠0,T_N≠g`],
  [Nonzero],[`α₁,β₁,β₂,γ₂,δ₁,δ₂,D,E,IC[1]`],
  [Exponents],[`e(β₁,g₂)=e(g,β₂)`, `e(δ₁,g₂)=e(g,δ₂)`, `e(T₁,g₂)=e(g,D)`, `e(T_N,g₂)=e(g,E)`],
  [Recurrence],[`e(〈z,T[1…N]〉,g₂)=e(〈z,T[0…N−1]〉,D)`],
  [Matrices],[Multiply local matrix M by z. Append z₀,z₁ for A only. Zero-pad to N, apply the inverse transform and combine with `T[0…N−1]` to obtain `F_M`. Check `〈z,A₁〉=F_A` and `〈z,B₁〉=F_B` separately.],
  [Groups],[`e(〈z,B₁〉,g₂)=e(g,〈z,B₂〉)`],
  [Quotients],[Set z to zero outside private indices for `(Y,d)=(L₁,δ₂)`. Repeat with z zero outside public indices for `(IC,γ₂)`. Require `e(〈z,Y〉,d)=e(〈z,A₁〉,β₂)·e(α₁,〈z,B₂〉)·e(F_C,g₂)`.],
  [Vanishing polynomial],[`e(〈z,H₁〉,δ₂)=e(〈z,T[0…N−2]〉,E−g₂)`],
)

#rid("EXACT-20") EstablishKey MUST match compiled shapes and VK digests. V MUST use its checked setup or register against an independent whole-artifact SHA pin from trusted setup records. Holder approval never authorizes verifier keys. H MUST cache only by whole-artifact SHA and recheck the VK pin. Distribution, registry protocol and persistent setup identifiers remain PROVISIONAL.

== Order, GraphName and the issuance link <sec-exact-dataset>

#rid("EXACT-21") H MUST apply Main Obtain (#msec("sec-profile-columns"), #col("COL-22")) with whole coverage and an authorized key. Rebuild all projections from canonical N-Quads and signed proof instants before verifying. Keep the immutable opening inputs, method, key, salt, message m and signature private.

#rid("EXACT-22") Order MUST preserve selection and agreement order in C. Require `minCredentials≤n=|C|≤S` and authorize every live slot. Reject duplicate (issuer IRI, canonical graph SHA) pairs across all keys and salts.

#rid("EXACT-23") GraphName MUST return blank `g{f}_{i}`. The choice of method IRI for framing is PROVISIONAL.

#table(columns: (23%,1fr),
  table.header([Component],[Value]),
  [f],[Lowercase hexadecimal `SHA(EXACTGN1‖h‖frame(methodIRI))`],
  [i],[Zero-based decimal slot index],
  [Identity of gᵢ in the relation],[i+1],
  [Source blanks],[`b{f}_{i}_{old}` where old is the canonical label without `_:`],
  [Default graph],[First occurrences of scoped triples (#col("COL-28") after hashing)],
  [GRAPH variable],[Credential graphs in slot order then `vcq:verifiedIssuers` even when empty],
  [Sole GRAPH IRI],[Use the issuer graph (#mreq("VCQ-DAT-3")). Nested GRAPH resets the scan scope.],
)

#rid("EXACT-24") For each live slot the relation MUST open one enabled #rref("EXACT-41") row, recompute m (#col("COL-16")) and verify the issuer signature (#col("COL-17")). Detect duplicates by issuer class and both graph digest halves. Verify both signature roles under SIG-1 with their respective challenges and integer reduction `hash=e+qL<r`, `0≤e<L`, `0≤q≤7`.

#table(columns: (23%,1fr),
  table.header([Opening],[Authentication under #col("COL-25")–#col("COL-31"), #col("COL-35"), #col("COL-36"), #col("COL-38") and #col("COL-53")]),
  [Both programs],[Open the signed triple count and every planned page under #col("COL-25") and #col("COL-26"). Open planned directory groups, keys, name views and reference columns under #col("COL-26") and #col("COL-53"). Keep unread roots opaque.],
  [Specialized ASK],[Open every date code for the Date case (#col("COL-27")) and the subject date for the Credential subject age case (#col("COL-36")).],
  [Algebra],[Keep the date digest and the subject date opaque.],
  [Padding],[Zero inactive slots through S except for required empty hashes, generator keys and identity nonces.],
)

== Credential checks <sec-exact-checks>

#rid("EXACT-25") For every live slot the relation MUST compare #col("COL-13") time codes. At t=`validityTime` require a start (`validFrom`, else `created`) with start≤t. Require `validUntil≥t` and `expires>t` when present. Independently, `earliestCreated` requires `created` to exist and be no earlier.

#rid("EXACT-26") H MUST supply a private Schnorr signature on M (#col("COL-41")) at the first covered occurrence of each distinct holder key A=aG. Require a usable #col("COL-13") key per covered slot.

#table(columns: (27%,1fr),
  table.header([SIG-1 step],[Value]),
  [Message],[`M=P(EXACTHL1,h_hi,h_lo)`, the halves of the request digest h],
  [Nonce],[`z=P(EXACTHN1,a,M)`, `kₙ=z mod L`],
  [Retry on zero],[Use `kₙ=P(EXACTHN1,z,M) mod L` with unreduced z. A second zero precludes signing. The failure interface remains PROVISIONAL.],
  [Challenge],[`R=kₙG`, `e=P(EXACTHC1,R_x,R_y,A_x,A_y,M) mod L`],
  [Response],[`sₕ=(kₙ+ea) mod L`],
  [Relation],[`sₕG=R+eA`],
)

#rid("EXACT-27") H MUST supply validated snapshots. #mreq("VCQ-CHK-6") governs listed digests. Both parties MUST refuse `statusPolicy` as unsupported unless the opening satisfies #col("COL-37").

With status enabled, authenticate all entries and padding (#col("COL-14")). Enforce #mreq("VCQ-CHK-4") and #mreq("VCQ-CHK-5") with a path from a zero bit for every entry.

#table(columns: (22%,1fr),
  table.header([Snapshot],[Construction]),
  [Bits],[1≤l≤2²⁰, leftmost first, zero low padding, depth d=bitLength(l−1)],
  [Nonzero mask b],[Revocation (1), suspension (2), both (3)],
  [Leaves],[`P(EXACTSL1,bit)`, `empty₀=P(EXACTSP1)`],
  [Parents],[`node(x,y)=P(EXACTSN2,x,y)`, `emptyⱼ₊₁=node(emptyⱼ,emptyⱼ)`],
  [Root],[At layer j append `emptyⱼ` for odd counts above one. Hash ordered pairs until one remains.],
  [Path],[Read index bits lowest first, zero indicating left. Zero-fill unused siblings through 32.],
  [Digest],[`P(EXACTSH1,u_hi,u_lo,b,l,d,root)` uses the URL digest u from #col("COL-13").],
)

== Commit <sec-exact-commit>

#rid("EXACT-28") Commit MUST bind exactly the n ordered #col("COL-16") messages mᵢ of C. It omits signatures, padding, wallet indices, policy rows, the result and all request data. Store a fresh uniform scalar `0≤s<L` in 32 canonical big-endian bytes. For an agreed k reuse the saved order and opening and require identical bytes.

+ For i=0,1,2 try u32 j from zero. Set `y=SHA("sparq/exact-g16/commit/v1"‖u8(i)‖u32(j))`. Skip j if y≥r or no curve point has that y. Choose the smaller x, multiply the point by eight and retain the first valid nonidentity subgroup point Bᵢ.
+ Compute the dataset digest `d=P(EXACTDS1,EXACTMS5,n,m₀,…,mₙ₋₁)`, with no messages when n=0. The linkable suites put `LINKMSG2` in place of `EXACTMS5` (#col("COL-32")). Split d into `(d_hi,d_lo)` and compute `K=sB₀+d_hi·B₁+d_lo·B₂`.
+ Encode k as K.y in 32 little-endian bytes with high bit `[K.x>−K.x]`. Require subgroup membership and exact round trip, allowing identity.

== The proof relation <sec-exact-relation>

#rid("EXACT-29") One witness MUST satisfy S1–S4 (#msec("sec-statement")) for the same C, D, checks, commitment, Q, complete R and public input. Each evaluation row carries a live bit and a partial mapping with three zeros per unbound cell. Only rows with that bit set contribute.

#note[OPTIONAL, MINUS, NOT EXISTS, aggregates and negation cover only presented credentials. Absence there says nothing about other wallet entries, other issuances or external data. A positive minimum cannot establish completeness.]

#rid("EXACT-30") Evaluation MUST produce these occurrences (Main Definition 2).

#table(columns: (23%,1fr),
  table.header([Operation],[Evaluation rows]),
  [Scan],[All scoped identity matches, one empty mapping for an empty pattern],
  [VALUES],[Keep every listed row. Each UNDEF cell is unbound.],
  [Join],[All pairs agreeing on shared bindings],
  [UNION],[Concatenated alternatives],
  [GRAPH],[Body solutions joined with each matching name],
  [OPTIONAL],[All compatible pairs passing the condition, otherwise the left occurrence once],
  [MINUS],[Remove a left occurrence only for a compatible right occurrence sharing a bound variable after outer substitution.],
  [FILTER, HAVING],[Occurrences yielding defined true],
  [EXISTS],[Test survival under substitution in the active graph.],
  [Subqueries],[Evaluate independently and check projected agreement.],
  [BIND],[Errors leave targets unbound.],
  [Project],[All occurrences],
  [DISTINCT, REDUCED],[One occurrence per identity tuple including absences],
)

#rid("EXACT-31") Repetition MUST emit each reachable pair once, including cycles for `+` and `*`. Use direct edges for `?`. Refuse more than 16 distinct edge endpoints. For `*` and `?` replace diagonals with zero-length pairs. A fixed endpoint t gives (t,t) even if absent. Without one, use (v,v) for each distinct subject or object v in the active graph. Apply both endpoint tests.

#rid("EXACT-32") Expressions MUST preserve true, false and error (#col("COL-29"), #rref("EXACT-39")). AND and OR follow SPARQL’s three-valued logic. Term errors leave cells unbound.

#table(columns: (25%,1fr),
  table.header([Operation],[Engine result within admitted domains]),
  [IF],[Selected branch],
  [COALESCE],[First bound value],
  [IN],[Return true if any comparison is true. Otherwise return an error if any comparison erred, else false. Empty IN is false.],
  [BOUND],[Nonzero identity],
  [Type tests],[Require bound operands.],
  [EBV],[Nonzero numeric, boolean or simple string value],
  [Comparability],[Compare signed values across families 3, 4 and 10, within each of families 5, 6, 7, 12 and 13 or within one packed language family. The engine compares families 12 and 13 with each other only when instants differ by more than 50,400,000 ms (#rref("EXACT-39")). Overflow doubles compare with families 3, 4 and 10.],
  [Equality],[Require bound operands. sameTerm compares identities. Value equality accepts identical terms or equal comparable values. Otherwise return false for comparable operands, either resource, two strings (7/8), either language string, date versus dateTime or two durations. Other pairs yield errors. Negate defined equality for inequality.],
  [Arithmetic],[Compute `a+b,a−b,ab/U` exactly. Round `aU/b` to nearest, ties away from zero. Nonnumbers and zero divisors give errors.],
  [Result family],[4 for division, priority 4,10,3 otherwise, unchanged for ABS. An integer outside the integer range counts as family 10.],
  [Integer overflow],[If `+`, `−`, `×`, unary minus or ABS on integers in the integer range leaves that range, return an overflow double. Round both operands to binary64, compute exactly and round the result to binary64, ties to even. Later sums and differences with an overflow double follow the same rule.],
  [ROUND, FLOOR, CEIL],[Preserve integers and return family 10 for decimals. ROUND ties toward positive infinity.],
  [Casting numbers or booleans],[Truncate toward zero for integers, with an error outside the integer range, and test nonzero for booleans.],
  [Time components],[Local dateTime components as integers except SECONDS, which has family 4 for a written fraction and family 10 otherwise],
  [TZ],[Original zone spelling],
  [TIMEZONE],[Signed minute offset (family 14) or error without a zone],
  [STR],[Untagged text or decoded IRI],
  [LANG],[Literal's tag or empty string],
  [DATATYPE],[Datatype by family],
  [STRLANG],[Require simple text.],
  [LANGMATCHES],[Match ASCII-insensitive equality or hyphen-delimited prefixes. The wildcard requires nonempty text.],
  [Positions],[One-based Unicode code points],
  [Needles],[Simple strings or matching tags],
  [STRBEFORE, STRAFTER],[Use the first match. Return the empty simple string if absent.],
  [Tags],[Preserve tags for successful substrings, case and replacement, and common tags for CONCAT.],
  [REPLACE],[Replace all matches.],
  [ENCODE_FOR_URI],[Percent-encode UTF-8 outside ASCII alphanumerics and `-_.~` using uppercase hexadecimal.],
)

An overflow double has value `V=v·U`, family 15 and identity `2²³⁶+7·2¹²⁶+V`. Its `xsd:double` spelling is the integer for magnitudes below 10¹⁵. Otherwise it is the shortest mantissa that reads back to the same value, with at least one digit after the point, then `E` and the exponent (2⁶³ is `9.223372036854776E18`).

#rid("EXACT-33") Grouping MUST emit one evaluation row per occupied key tuple or one global row even on empty input. Ignore unbound arguments. DISTINCT compares identities or whole mappings for `COUNT(*)`.

#table(columns: (26%,1fr,20%),
  table.header([Aggregate],[Result],[Empty input]),
  [COUNT],[Occurrence count],[Integer zero],
  [SUM, AVG],[Promote sums as addition. Divide by count for AVG using family 4 division. Nonnumeric inputs leave both unbound.],[Integer zero],
  [MIN, MAX],[Extrema by order key. For equal keys use the `NUMERIC4` quantity key where the plan reads it, else the VALUES position (MIN first, MAX last), else the least identity for MIN and the greatest for MAX.],[Unbound],
  [SAMPLE],[#rref("EXACT-47")],[Unbound],
  [GROUP_CONCAT],[Lexical forms in the #rref("EXACT-47") order with the specified separator or one space. DISTINCT keeps the first occurrence.],[Empty string],
)

#rid("EXACT-34") Rank MUST count strictly preceding evaluation rows under lexicographic ASC/DESC keys. For rank class Ri compute `key=i·2²⁴¹+offset`.

#table(columns: (30%,38%,1fr),
  table.header([Rank class],[Terms],[Offset]),
  [R0, R1],[Unbound/error, blank],[0],
  [R2],[IRI],[Reversible payload],
  [R3–R8],[Numeric, boolean, dateTime, date, simple string, tagged string],[2¹²⁶+value. For dateTime use 2¹²⁶+2·value, plus one if zoned.],
)

Subject keys under #col("COL-49") replace the IRI offset. For each Slice order rows under #rref("EXACT-46") and keep the clamped half-open OFFSET/LIMIT window.

#rid("EXACT-35") CONSTRUCT MUST reuse template blanks within solutions and allocate fresh ones across solutions. Skip triples with unbound or literal subjects, non-IRI predicates or unbound objects. Break ties in template order by success bits and variable identities, using zeros on failure. Slice solutions before taking the triple set.

== Canonical result and EncodeResult <sec-exact-result>

#rid("EXACT-36") Both parties MUST apply #msec("sec-canonical-result") to a single result matching Q. Reconstruct computed terms by family and reject undecodable cells. For CONSTRUCT round-trip canonical default-graph N-Quads under #cite("RDF-CANON").

+ For each SELECT blank permutation, stable-sort by rank, or zero if unordered, then by public row key and blank indices. The public row key compares unbound before blanks, then IRIs before literals by spelling if unordered. For ordered results it is the projected object under #rref("EXACT-46") or empty.
+ Choose the lexicographically least compact JSON. For unordered results V repeats minimization. For ordered results V checks first use and #rref("EXACT-38").

#rid("EXACT-37") EncodeResult MUST return canonical bytes, the ASK boolean or nonemptiness bit and release words for QR, entry and canonical R. Reject wrong forms, excess and encoding failures under #rref("EXACT-45").

#table(columns: (27%,1fr),
  table.header([Form],[Release words]),
  [Specialized ASK],[None],
  [Algebra prefix (complete for ASK)],[(identity,family,value) per parameter occurrence],
  [`TEXTMAP1` constants],[For strings, big-endian integers of successive 31-byte chunks of s. STRENDS takes the view 11 words of s from the first that contains a byte of s. LANGMATCHES takes lowercase s then uppercase s. A `*` range and case and cast views have none. For single characters, their codes (lowercase then uppercase for flag `i`). For SUBSTR, `min(n,128)+1`.],
  [SELECT, CONSTRUCT],[Append total count and J records with zero padding. Each record contains a marker then W projected identities or subject,predicate,object (W=3), or the released cell of #rref("EXACT-48"). Encode absence as zero and blank i as i+1.],
  [Unordered marker],[Multiplicity per maximal equal run (one per triple)],
  [Ordered marker],[2 per strict public row-key descent, 1 otherwise per occurrence],
)

#rid("EXACT-38") The relation MUST match the answer bit to existence and any released total to the number of live evaluation rows. Map used labels privately and injectively to nonzero blank identities. Check unordered multiplicities. Prove a bijection to matching ordered positions with nondecreasing ranks increasing strictly at marker 2.

== Exclusions and fixed choices <sec-exact-refusals>

#rid("EXACT-39") Implementations MUST preserve earlier Main failures and ordinary SPARQL errors. Only procedure cases apply (#mreq("VCQ-ANS-6")). One fixed procedure determines all value uses and the answer.

#table(columns: (27%,1fr),
  table.header([Stage],[Failures and exclusions]),
  [Create 8 (values)],[Exclude value uses of floats, doubles, integer derivatives, invalid or unsupported XSD forms, zoned dates and durations, except as #rref("EXACT-32") and #rref("EXACT-48") define them. Exclude mixed local/zoned comparisons, language EBV and reads outside COL Table 7.],
  [Create 8 (results)],[Exclude overflow, inexact rescaling, failed reconstruction, excess blanks, incompatible order or results, empty CONSTRUCT, triple terms and directional literals.],
  [Prove (Create 12)],[Refuse an excluded procedure. A different result from an unexcluded procedure gives another failure.],
)

Check Main’s implicit `Z`, comparison errors, canonical order (language tags and term ties) and JCS #cite("RFC8785").

== Encode the statement <sec-exact-statement>

#rid("EXACT-40") Both parties MUST reconstruct x from stored QR, entry, resolved policy and AP (Main Table 6). For Ctx, decode multibase fields and hash the concatenated bytes in table order with SHA. The descriptor fixes `SHA256` although field hashes use Poseidon2.

#table(columns: (25%,1fr),
  table.header([Encoding],[Fields in order]),
  [Prefix],[`EXACTX02`],
  [Separate frames],[Method IRI, suite, profile, descriptor `hidden/freshProof/SHA256/{kind}/exact/[]` (replace `{kind}` with the uppercase query form), domain, original Q including whitespace, canonical result bytes],
  [Fixed],[`challenge‖u64(from)‖u64(until)` #linebreak() `‖u32(maxPresentationBytes)‖u32(maxResultSize)` #linebreak() `‖verificationKey`],
  [Bytes],[`S,ρ,hasList,hasAgreedK,hasStatus,hasHolder` (ρ counts resolved rows)],
  [If agreed],[QR's k],
  [If pinned],[`frame(listURL)‖rawDigest`],
  [Scope],[Frame IRIs without a count. `{}` sets hasHolder without frames.],
)

#rid("EXACT-41") Both parties MUST compute `authᵢ=P(EXACTAU1,I_hi,I_lo,K_x,K_y,schemaWord,class,scope,sel)` in resolved row order. Pad to 16 with zeros.

#table(columns: (23%,1fr),
  table.header([Field],[Source]),
  [`I_hi,I_lo`],[#col("COL-15") identity halves],
  [`K_x,K_y`],[Issuer key coordinates],
  [Issuer #dfn[class]],[Issuer IRI's first one-based row position],
  [`schemaWord`],[The entry's schema word as an integer (#col("COL-2"))],
  [Scope],[Binding membership bit],
  [`sel`],[Issuer IRI identity for algebra, eligibility for specialization],
)

#rid("EXACT-42") Both parties MUST derive the sole Groth16 input `u=P(words)`. Include 32 words plus 33 with status and any release words.

#table(columns: (12%,1fr),
  table.header([Order],[Words]),
  [1],[`EXACTST2,split(Ctx),split(h),ρ,auth₀,…,auth₁₅`],
  [2],[`split(type),timeCode(validityTime),` #linebreak() `timeCode(earliestCreated),minCredentials,cutoff,issuerOnly` #linebreak() Use the #col("COL-15") type digest for T. Algebra sets `cutoff=10101` and `issuerOnly=0`.],
  [3],[With status, append `allowMissingStatus` and 16 ordered (snapshot,present) pairs padded with (0,0). A listed zero digest keeps `present=1`.],
  [4],[Release words, answer bit, K.y and `bit(K.x>−K.x)`],
)

== Prove <sec-exact-prove>

#rid("EXACT-43") H MUST run Prove on x,w with separate Main Create 11 approval.

+ Check shape approval, policy, openings, signing evidence, snapshots and agreement. Match the full evaluation to x.
+ Use #rref("EXACT-18")'s matrices, a satisfying assignment and fresh independent uniform field randomizers.
+ Encode and self-verify before returning bytes. Recheck window and AP bounds before release.

Assemble AP under Main Table 3.

== Method Verify <sec-exact-verify>

#rid("EXACT-44") After Main Verify 1–12, V MUST check x and decoded proof against its established VK.

+ Repeat admission, compilation, pin, agreement, codec and result checks. Recompute release words and u.
+ Succeed exactly when `e(π_A,π_B)=e(α₁,β₂)·e(IC[0]+u·IC[1],γ₂)·e(π_C,δ₂)`.

Only then run Main Accept (#mreq("VCQ-ALG-13")) with a challenge store shared across methods. Credit only the confirmed original session.

== Errors <sec-exact-errors>

#rid("EXACT-45") Services MUST report the first failure under Main Table 8 and #mreq("VCQ-ALG-14"). Keep internal errors local. The engine reports `Refused` for holder read, present and prove failures. Its mapping to Main errors remains PROVISIONAL.

#table(columns: (36%,1fr),
  table.header([Site],[Main error]),
  [Approval, expiry, method availability],[`CONSENT_REFUSED_ERROR`, `REQUEST_EXPIRED_ERROR`, `NO_ACCEPTABLE_PROOF_METHOD_ERROR`],
  [Supports (checks, other)],[`UNSUPPORTED_CREDENTIAL_CHECK_ERROR`, `PROOF_METHOD_NOT_ADMITTED_ERROR`],
  [EstablishKey, Policy],[`VERIFICATION_KEY_MISMATCH_ERROR`, `ISSUER_POLICY_ERROR`],
  [Build, checks, bounds],[`CREDENTIAL_NOT_ADMITTED_ERROR`, `CREDENTIAL_CHECK_FAILED_ERROR`, `BOUND_EXCEEDED_ERROR`],
  [Agreement, exclusion, other proving failure],[`INPUT_COMMITMENT_MISMATCH_ERROR`, `RESULT_NOT_PROVABLE_ERROR`, `PROOF_CREATION_ERROR`],
  [EncodeResult (Create 8 or 12, Verify 13)],[`PROOF_CREATION_ERROR`, `METHOD_PROOF_ERROR` respectively],
  [Canonicalization limits],[`RESOURCE_LIMIT_ERROR`],
  [Result form, size, mode],[`RESULT_FORM_ERROR`, `RESULT_SIZE_ERROR`, `SIGNATURE_MODE_ERROR`],
  [Verify 13, unavailable backend],[`METHOD_PROOF_ERROR`, `BACKEND_UNAVAILABLE_ERROR`],
  [Accept],[`VALIDITY_WINDOW_ERROR`, `CHALLENGE_REPLAY_ERROR`, `CHALLENGE_STORE_ERROR`],
)

= Security considerations <sec-exact-security>

This section is non-normative.

No published bound covers this method, so it makes no claim under #mreq("VCQ-STM-1"), #mreq("VCQ-STM-2") or #mreq("VCQ-STM-4").

#cite("ZKSPARQL-SECURITY") defines STORE (atomic challenge consumption) and CA1 (honest, complete issuer projection). Where duplicate checks compare graph digests, S1 holds only under CA1 (#col("COL-38")).

#table(columns: (22%,44%,1fr),
  table.header([Property (#mreq("VCQ-MTH-6"))],[Classical adversary (*Assumed*)],[Quantum adversary (*Assumed*)]),
  [Service soundness (S1–S4)],[A bound would require honest setup, secret destruction, Groth16 knowledge soundness for the extended artifact (#rref("EXACT-18")), binding encodings, independent commitment bases, #col("COL-17") unforgeability, CA1, correct evaluation and checks, and STORE.],[Groth16 extraction and issuer authenticity fail (#cite("ZKSPARQL-SECURITY"), columnar credentials).],
  [Binding],[Agreement binds C given independent bases and collision resistance of P (#rref("EXACT-28")). Binding x also assumes injective encodings, collision resistance of SHA, P and truncated term hashes, and uniqueness across approved keys (#rref("EXACT-42")).],[Computing discrete logarithms breaks commitment binding (#rref("EXACT-28")).],
  [Possession],[Extraction gives signature access. Freshness requires unforgeability and unpredictable challenges (#rref("EXACT-26")). Delegation remains possible.],[Without extraction, acceptance cannot establish access (#rref("EXACT-18")).],
  [Replay],[STORE permits one acceptance per challenge (#rref("EXACT-44")).],[STORE gives the same limit without assured request binding (#rref("EXACT-44")).],
  [Completeness],[Proof success assumes matching setup, compilation and encoding. Service also needs approvals, availability, bounds, window and consumption (#mreq("VCQ-STM-2")).],[Both require the same premises (#mreq("VCQ-STM-2")).],
  [Witness privacy],[Hiding requires honest setup, independent fresh randomness and Groth16 zero knowledge (#rref("EXACT-43")).],[Stored proofs require statistical or perfect hiding and zero knowledge (#col("COL-30")).],
  [Unlinkability],[Unlinkability requires one fixed entry and mode, fresh k and no recurring list or other observation (@sec-exact-privacy). Otherwise presentations are *linkable*.],[Passive records also require statistical hiding and zero knowledge. Repeated k is *linkable* (#mreq("VCQ-MTH-11")).],
)

= Privacy considerations <sec-exact-privacy>

This section is non-normative.

Under either policy, any recurring observation makes the configuration *linkable*. Witness privacy excludes answers, selection and approval choices, query history, refusals, timing, transport and remote prover access.

#table(columns: (29%,1fr),
  table.header([Class (#mreq("VCQ-MTH-11"))],[Observations outside R]),
  [Request-determined],[Main Table 3 fixes contexts, types and purpose. QR and the entry fix method, domain, challenge, request digest, mode, reuse and proof length.],
  [Derived],[The fields and R determine wrapper syntax and length.],
  [`trustListContent`],[List bytes, length, verification method IRIs and keys are request-determined only if the pin uniquely fixes the bytes. Otherwise they recur.],
  [Fresh],[A new k and proof require joint independence and zero knowledge given successful encoding. Otherwise both recur.],
  [Recurring],[An agreed k and H’s choice among entries or modes always recur.],
)

= Appendix A. Test vectors <sec-exact-vectors>

This section is non-normative.

Use COL A.2 with listed issuer `urn:authority:1` and verification method `urn:key:1`. Omit checks, lists and agreement.

#table(columns: (32%,1fr),
  table.header([v3 input],[Test value]),
  [Bounds],[`S=minCredentials=maxResultSize=1`, `maxPresentationBytes=4096`],
  [Domain, window],[`https://shop.example`, `from=1`, `until=90`],
  [Synthetic h, VK pin, challenge],[32 repetitions of hexadecimal 08, 09, 04 respectively],
  [Commit],[s=1],
)

Omit Q's final newline.

#text(size: 8pt)[
```
ASK { ?s <https://schema.org/birthDate> ?d FILTER(?d <= "2009-05-23"^^<http://www.w3.org/2001/XMLSchema#date>) }
```
]

Set `columnSchema` to `[76,73,67,69,78,67,69,51]` (`LICENCE3`). Expect true, the default scan scope, cutoff 20090523, eligibility 1, issuerOnly 0, class 1, header `01000000000000` and no release words. Field values are big-endian. B₀–B₂ and k are wire bytes. M, R and sₕ form a separate holder vector for a=1 with the signature in SIG-2 byte order.

Separately, DecodeTrustList takes `[[suite,"urn:authority:1","urn:key:1",K]]` with the suite and COL Appendix A Multikey K as JSON strings (204 bytes, one row). For the snapshot encoder alone, use `https://example.org/list`, both purposes, l=3, hexadecimal byte 80 and d=2.

#block[
#set text(size: 8pt)
#table(columns: (23%,1fr),
  table.header([Value],[Expected hexadecimal encoding]),
  [B₀ (j=1)],[`d1edfe2c35eb9b2a69aa31d41d25f6cc3e77ff989f5e9e2b59d544606ce56392`],
  [B₁ (j=36)],[`53be71c51a7ebd61fc510a18a82feda96f3a855d1f4e570343c84b31307feb0d`],
  [B₂ (j=17)],[`69212bcfb0f426553afdc08297100aa172cbbbb2df2bfb5dbeeba023b01e8a96`],
  [f],[`876b8cd85e6f39f31ccff8263fbba9d117ff085b2fc313519a8d096f620d8b42`],
  [m (COL A.2)],[`06d141f6ccd9e3039b14ac30b831a6d3486b184fca31ce187f67e5bc6c537b8a`],
  [auth₀ (#rref("EXACT-41"))],[`26b0806e12e77572dcf62796964e8fdde18b37b591f6dd4fb11af309663e0188`],
  [d],[`164f8c7b4da402398a783896870f9ceddcf2e3336b865a11d7f95c95bdd50a80`],
  [k],[`7c7c5d0fc4aa6ef4990b635ccfb124bc6425a1dfe4c405d9dcdb53c9197d0084`],
  [Ctx],[`d1e93175f3add69405405356f648bd2de16c3610c094c2d33fd465667e2f931d`],
  [u],[`0ab4039769904d5dd5c300be5bd7396ca6edff09e43a59c59b1dff245cf3445f`],
  [M],[`05ff2fdda53cbcec8f23702ea8ca0e732aa0cdf701b7852974d79df61c7293f9`],
  [R],[`e10d8e7186fbc51389602200f235ede871b43897b50071ef1b2f19b1e3828a14`],
  [sₕ],[`fde778edea354cd172937c0926465b41377d74100611e65c79d7aa9673b88600`],
  [List SHA],[`3df2d9eea526cd2d3428f806e15efb3f2e9f651905d9573da20570c6c86a789c`],
  [Snapshot],[`162ecbf6ada80187909ee3e843d71aa52370953af6da95d3a761f12aa806f87c`],
)
]

For `SELECT ?x WHERE { VALUES ?x { 1 1 UNDEF } }` with maxResultSize=3 and I=2²³⁶+2¹²⁶+U, expect `[I,3,U,I,3,U,3,1,0,2,I,0,0]` and bit 1. Compilation rejects `maxResultSize=2`. Order rejects the same credential twice. Verify rejects a 127-byte proof or an identity proof point before pairing.

= Appendix B. Compatibility <sec-exact-compatibility>

This section is non-normative.

#block[
#set text(size: 8pt)
#table(columns: (2.4fr,1fr,1.2fr,1fr,1.3fr,1.2fr,1.3fr,2.2fr),
  table.header([Main Table 4 identifier],[Specified],[Policy],[Mode],[Entry points],[#cite("ENGINE") support],[Vector],[Needed for support (#mreq("VCQ-MTH-8"))]),
  [`schnorr-poseidon2-columns-v3`],[Yes],[Listed keys or pinned list],[Hidden],[See below],[Yes],[Appendix A components],[—],
  [`eddsa-rdfc-2022`],[No],[—],[—],[None],[None],[None],[Signature and canonical RDF projection],
  [`ecdsa-rdfc-2019`],[No],[—],[—],[None],[None],[None],[ECDSA and canonical RDF projection],
  [`eddsa-jcs-2022`],[No],[—],[—],[None],[None],[None],[Signature and authenticated JCS conversion to RDF],
  [`ecdsa-sd-2023`],[No],[—],[—],[None],[None],[None],[Containment evidence],
  [`bbs-2023`],[No],[—],[—],[None],[None],[None],[Derived proof and containment],
  [`application/vc+jwt`],[No],[—],[—],[None],[None],[None],[JOSE envelope, algorithm and conversion],
  [`application/vc+cose`],[No],[—],[—],[None],[None],[None],[COSE envelope, algorithm and conversion],
  [MerkleRoot family],[No],[—],[—],[None],[None],[None],[Each signature, root and complete scan],
)
]

The engine supports fresh or agreed k through `Imported::import`, `Plan::bounded`, `Setup::generate_for`, `Approved::prove_many` and `VerifierKey::verify`. The draft carrier names #iri("urn:sparq:vcq:issuance:columns:v1") as the securing mechanism. The publication URL, context catalogue and setup files remain PROVISIONAL.

#col("COL-42")–#col("COL-47") specify the separate PROVISIONAL revealed method #iri("urn:sparq:vcq:method:exact-g16-linkable:compact:v2"). Its presentations are *linkable by design*. H refuses unless both `allow_linkable` and request-specific selection consent are present. All S slots are live. Each credential adds 96 bytes (Ed25519) or 2,452 bytes (ML-DSA-44) to the 128-byte proof.

= Appendix C. Requirement index <sec-exact-req-index>

This section is non-normative.

#table(columns: (46%,37%,1fr),
  table.header([Requirements],[Section],[Roles]),
  [#rref("EXACT-1")],[@sec-exact-conformance],[Both],
  [#rref("EXACT-2")],[@sec-exact-declaration],[Both],
  [#rref("EXACT-3")],[@sec-exact-entry],[Both],
  [#rref("EXACT-4")],[@sec-exact-limits],[Both],
  [#rref("EXACT-5")–#rref("EXACT-7")],[@sec-exact-policy],[Both],
  [#rref("EXACT-8")],[@sec-exact-supports],[Both],
  [#rref("EXACT-9")–#rref("EXACT-16")],[@sec-exact-compile],[Both],
  [#rref("EXACT-46")–#rref("EXACT-48")],[@sec-exact-order],[Both],
  [#rref("EXACT-17")],[@sec-exact-proof],[Both],
  [#rref("EXACT-18")–#rref("EXACT-20")],[@sec-exact-key],[Both],
  [#rref("EXACT-21"), #rref("EXACT-22")],[@sec-exact-dataset],[H],
  [#rref("EXACT-23"), #rref("EXACT-24")],[@sec-exact-dataset],[Both],
  [#rref("EXACT-25")–#rref("EXACT-27")],[@sec-exact-checks],[Both],
  [#rref("EXACT-28")],[@sec-exact-commit],[H],
  [#rref("EXACT-29")–#rref("EXACT-35")],[@sec-exact-relation],[Both],
  [#rref("EXACT-36")–#rref("EXACT-38")],[@sec-exact-result],[Both],
  [#rref("EXACT-39")],[@sec-exact-refusals],[Both],
  [#rref("EXACT-40")–#rref("EXACT-42")],[@sec-exact-statement],[Both],
  [#rref("EXACT-43")],[@sec-exact-prove],[H],
  [#rref("EXACT-44")],[@sec-exact-verify],[V],
  [#rref("EXACT-45")],[@sec-exact-errors],[Both],
)

= Appendix D. Revision history <sec-exact-revisions>

This section is non-normative.

The initial draft dates from 16 December 2026. The revision for profile `algebra-bn254-v12` follows suite `schnorr-poseidon2-columns-v3`, adds `columnSchema` and #rref("EXACT-46")–#rref("EXACT-48"), and changes numeric identities, ranges and tie rules. Its proofs, keys and presentations are not interchangeable with those of earlier profiles.

= References <sec-exact-refs>

== Normative references <sec-exact-refs-normative>

#references((
  ("ZKSPARQL-ANSWERS", [The sparq project. `zksparql-answers`.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. `zk-columnar-credentials`.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. `zk-term-encodings`.]),
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project. `zk-signature-algorithms`.]),
  ("RFC2119", [IETF. RFC 2119, Key words for use in RFCs to Indicate Requirement Levels.]),
  ("RFC8174", [IETF. RFC 8174. BCP 14.]),
  ("GROTH16", [J. Groth. On the Size of Pairing-Based Non-interactive Arguments. EUROCRYPT 2016.]),
  ("FIPS180-4", [NIST. FIPS 180-4, Secure Hash Standard.]),
  ("RDF-CANON", [W3C. RDF Dataset Canonicalization 1.0, Appendix A.]),
  ("SPARQL12-QUERY", [W3C. SPARQL 1.2 Query Language.]),
  ("RFC8785", [IETF. RFC 8785, JSON Canonicalization Scheme (JCS).]),
))

== Informative references <sec-exact-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. Informative. `zksparql-security`.]),
  ("ZKSPARQL-CIRCUIT", [The sparq project. `zksparql-circuit-method`.]),
  ("ENGINE", [The sparq project. `sparq-zk-exact` and `sparq-merkle-suite`, revision `0cea3a9bb`.]),
))
