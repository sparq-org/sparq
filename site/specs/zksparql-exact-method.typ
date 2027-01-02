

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
#let sig = requirement.with("../zk-signature-algorithms/")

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

No external audit covers this research prototype #cite("ENGINE"). The method is PROVISIONAL. Parser limits, credential contexts and setup distribution remain open.

= Introduction <sec-exact-intro>

Notation follows #cite("ZKSPARQL-ANSWERS") (Answers), #msec("sec-terminology") and Definitions 1–3 and 6. COL, ENC and SIG denote #cite("ZK-COLUMNAR-CREDENTIALS"), #cite("ZK-TERM-ENCODINGS") and #cite("ZK-SIGNATURE-ALGORITHMS").

COL defines page, cell, family and column opening. Let S=`maxCredentials`. The first `|C|` of S credential #dfn[slots] are #dfn[live].

== Conformance <sec-exact-conformance>

#rid("EXACT-1") Appendix C lists the requirements on Holder (H) and Verifier (V). Capitalized keywords follow BCP 14 (#cite("RFC2119"), #cite("RFC8174")). Each identifier’s MUST governs imperatives, steps and table rows until the next identifier or heading. Conformance claims MUST identify the method IRI, parameters, policy, mode, checks, query forms and proof representation (#mreq("VCQ-MTH-9")).

= Data model <sec-exact-data>

== Method declaration <sec-exact-declaration>

#rid("EXACT-2") For #iri("urn:sparq:vcq:method:exact-g16:v2"), ResultKind MUST return `exact` for `vcq:hidden` over whole `vcq:Columns` credentials and fail otherwise. Accept only `freshProof` (#mreq("VCQ-REQ-24")). Reject entries with `parameters.inProofHash`. Only the query answer conveys credential claims. Derive is inapplicable. Proofs use Groth16 #cite("GROTH16") over BN254 with an approved verifying key (VK).

== Proof method entry <sec-exact-entry>

#rid("EXACT-3") The entry MUST carry #rref("EXACT-2")'s method, `verificationKey` (32-byte SHA-256 of the compressed unprepared VK) and exactly these `parameters`.

#table(columns: (32%,1fr),
  table.header([Member],[Required value]),
  [`profile`],[`algebra-bn254-v16`],
  [`schema`],[T is #iri("https://licensing.example/vocab#DrivingLicence").],
  [`columnSchema`],[Array of eight integers, the ASCII bytes of one #dfn[schema word] from COL Table 3. A #dfn[wide] schema word is any except `LICENCE3`. A pinned trust list (#rref("EXACT-6")) and the linkable method (Appendix B) require `LICENCE3`.],
  [`allowedTypes`],[`[T]`],
  [`maxCredentials`],[Integer S (1–4)],
  [`minCredentials`],[Integer minimum (0–S) under #rref("EXACT-9")],
  [`pseudonym`],[Scope and use limit of a pseudonym (#rref("EXACT-55")). Omitted if none is requested.],
  [`signedStatus`],[Status lists that the issuers signed (#rref("EXACT-54")). Omitted if none are listed.],
  [`dataConditions`],[The names of the data conditions that Q needs (#rref("EXACT-53")), as an array in the order listed there. Omitted if there are none.],
)

All other profile names that start with `algebra-` and the method IRIs #iri("urn:sparq:vcq:method:exact-g16:v1") and #iri("urn:sparq:vcq:method:exact-g16-linkable:v1") are reserved. Implementations MUST refuse them.

== Limits and encodings <sec-exact-limits>

#rid("EXACT-4") Implementations MUST apply Answers validation, byte encoding, Digest (h), canonicalization and local pins for #iri("https://w3id.org/sparq/vcq/v1") and #iri("https://www.w3.org/ns/credentials/v2"). Check sizes first and fetch nothing during processing.

#table(columns: (27%,1fr),
  table.header([Notation],[Encoding]),
  [`u8,u16,u32,u64`],[Unsigned big-endian integers],
  [Strings, ‖],[UTF-8, byte concatenation],
  [Framing],[`frame(t)=u64(byteLength(t))‖t`],
  [SHA],[SHA-256 #cite("FIPS180-4")],
  [P],[#enc("ENC-9") over BN254's scalar field of order r],
  [#dfn[word]],[One field element in 32 big-endian bytes],
  [`split(x)`],[`(x_hi,x_lo)` gives the two 16-byte halves as unsigned big-endian integers.],
  [G,L],[Baby Jubjub generator and order under SIG],
)

Each label of ENC #link("../zk-term-encodings/#tab-domains")[Table 4] (#enc("ENC-11")) prefixes SHA input with its eight ASCII bytes or supplies their big-endian integer as P’s first argument, which for `EXACTAU2` also packs row fields (#rref("EXACT-41")). `EXACTSH3` instead enters a capacity word (Appendix E).

#table(columns: (28%,1fr),
  table.header([Input],[Limits]),
  [QR],[65,536 bytes overall, 16,384 for Q, nonempty domain, fresh unpredictable nonzero 32-byte challenge],
  [Inclusive window],[UTC whole seconds (`Z`), Unix times `0≤from<until≤253402300799`],
  [Dataset],[S times the schema capacity in triples before merging, their named copies and S issuer triples],
  [`maxResultSize`],[Positive u32 counting ASK once, SELECT occurrences or distinct CONSTRUCT triples],
  [Result],[16 variables per schema and result, 256 released rows or triples. If more than one released column can hold a blank, the number of these columns times J (#rref("EXACT-12")) is at most 5.],
  [Canonicalization (QR, credential, CONSTRUCT)],[262,144/524,288/131,072 bytes each way, 256 quads, 4,000 Hash N-Degree Quads calls and 20,000 permutation steps each],
  [`maxPresentationBytes`],[Preflight this positive u32 with a zero commitment, dummy proof, any list, and an empty SELECT with the actual header or a false ASK for ASK and CONSTRUCT. Recheck AP against this limit and 1,048,576 bytes.],
)

== Issuer policy and check inputs <sec-exact-policy>

#rid("EXACT-5") Implementations MUST accept only `IssuerKeys` and `TrustListReference` (Answers Table 2). Require 1–16 resolved rows in stored order.

#table(columns: (26%,1fr),
  table.header([Field],[Requirement]),
  [Mechanism],[`securingMechanism:["Columns"]`, suite from #col("COL-2") and the entry's `columnSchema` for every row],
  [Absolute IRIs],[Repeatable issuer of at most 256 bytes, unique verification method],
  [Key],[One canonical nonidentity prime-order SIG-6 Multikey per requirement, possibly shared, with the issuer as controller],
)

#rid("EXACT-6") DecodeTrustList MUST return Columns authorizations in row order.

+ Require one absolute `http://` or `https://` IRI with nonempty authority excluding `@`. Check the SHA pin against ≤65,536 preloaded bytes.
+ Parse a compact JSON array of four-string rows `[suite,issuer,verificationMethod,publicKeyMultibase]`. Apply #rref("EXACT-5") with schema word `LICENCE3` and require identical reserialization. Include those bytes as `trustListContent` only for this policy.

#rid("EXACT-7") Implementations MUST validate optional inputs.

#table(columns: (29%,18%,1fr),
  table.header([Input],[If absent],[If present]),
  [`validityTime`, `earliestCreated`],[Unchecked],[Use independent signed Unix milliseconds, UTC years 0001–9999 with `Z` and three fractional digits only for nonzero milliseconds.],
  [`holderBinding`],[None],[`{}` covers all. Otherwise 1–16 issuer IRIs of resolved rows form a set, whose supplied sequence #rref("EXACT-40") hashes.],
  [`statusPolicy`],[Disabled],[Preserve 1–16 distinct snapshot digests in supplied order as canonical words below r. Default `allowMissingStatus` to false.],
  [`inputCommitment`],[Fresh],[Decode under #rref("EXACT-28").],
)

= Algorithms <sec-exact-algorithms>

== Supports <sec-exact-supports>

#rid("EXACT-8") Supports MUST accept only jointly supported entries, modes, policies, limits, checks and queries. Before wallet access H MUST validate the artifact (#rref("EXACT-19")), match the authenticated peer origin to the domain and obtain consent to any `dataConditions`, any lists of `signedStatus` and an ordered selection of wallet entries valid for either answer. Supports MAY raise `PROOF_METHOD_NOT_ADMITTED_ERROR` for three excesses that QR alone determines.

+ The largest possible answer exceeds `maxPresentationBytes` or 1,048,576 bytes.
+ The key bits that the program compares exceed 128 MiB at 160 bytes each.
+ Evaluation of a query that reads neither credential data nor GRAPH (#rref("EXACT-49")) exceeds 16,384 bytes in one term or 100,000 work units.

== Compile the query <sec-exact-compile>

#rid("EXACT-9") Implementations MUST compile Q under Answers Definition 2 with simple entailment. A #dfn[public pattern] reads neither credential data nor GRAPH, except in outermost filters whose whole condition, after joining the FILTERs of a group, is one EXISTS over a basic graph pattern without variables.

+ Allow only ASK, CONSTRUCT and SELECT without dataset clauses. Reject SERVICE, triple terms, ADJUST, a `VERSION` that #mreq("VCQ-REQ-4") does not permit, codepoint escapes outside strings and IRIs, more than 96 nested levels of algebra, expressions, paths or brackets, a pattern that lies, also through EXISTS, inside more than 16 algebra nodes that are a Slice or a Group with MIN or MAX, and a GROUP BY alias that equals another alias or a listed grouping variable.
+ Try #rref("EXACT-10") first, then the algebra of #rref("EXACT-11")–#rref("EXACT-15"). Reject unlisted forms.
+ Require `minCredentials≥1` if the program, including nested queries and a public tail (#rref("EXACT-52")), contains OPTIONAL, MINUS, grouping, Slice, IF, NOT, `!=`, NOT IN or NOT EXISTS, or EXISTS, AND or OR other than as a FILTER condition or an operand of AND or OR within one.
+ Reject variable-predicate scans and negated property sets anywhere alongside `< <= > >=`, ORDER BY, MIN or MAX.
+ Before setup, evaluate programs lacking both GRAPH and page reads on empty input and refuse unrepresentable results. V compares R with its own evaluation.

#rid("EXACT-10") A specialized ASK MUST match one of these cases after removal of an optional Project. Only the filters named are permitted.

#table(columns: (18%,1fr),
  table.header([Case],[Rule]),
  [Scope],[Peel GRAPH wrappers without shared variables around GRAPH. The innermost GRAPH sets the #dfn[scan scope] unless a peeled IRI other than `vcq:verifiedIssuers` forces an empty scope.],
  [Any triple],[Match one default-graph triple pattern with three distinct variables, or a path between two distinct variables in which every alternative is a negated property set, possibly inverse, that omits at least one of `rdf:type`, `cred:issuer` and `cred:credentialSubject`. Set cutoff 10101 and issuerOnly.],
  [Credential subject age],[Match, in this order, `?c rdf:type cred:VerifiableCredential`, `?c cred:credentialSubject ?s`, `?s schema:birthDate ?d` and the filter `?d <= literal`, with distinct variables in the default graph. Refuse unless `S=minCredentials=1`. Refuse with `UNSUPPORTED_CREDENTIAL_CHECK_ERROR` unless `validityTime` is present, `statusPolicy` has `allowMissingStatus` false and `holderBinding` is `{}`.],
  [Issuer],[Use `GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer O }`. O is the required issuer IRI or a variable distinct from g. Alone, it allows a graph variable distinct from g and O and uses cutoff 10101. Set issuerOnly unless forced empty.],
  [Date],[Match `?s <https://schema.org/birthDate> ?d` with distinct variables and exactly one outer or inner `?d <= literal` filter. Convert the timezone-free #col("COL-12") date to cutoff YYYYMMDD.],
  [Date scope],[Use the default graph, an empty scope for GRAPH IRIs or named graphs for distinct `?g`. Only `GRAPH ?g` may join the fixed issuer pattern on g in either order. Keep O distinct from s,d.],
  [Answer],[For Credential subject age, require a nonzero subject date (#col("COL-48")) and return `subject date≤cutoff`. Otherwise return true exactly when a live slot with `sel=1` (#rref("EXACT-41")) satisfies `issuerOnly` or contains a date code with `0<code≤cutoff`.],
)

#rid("EXACT-11") Compilers MUST derive the tree locally. Number variables from zero at first encounter. Pattern blanks act as variables in a separate namespace. Index parameters separately from zero, one per constant occurrence, and encode them by #col("COL-9") with the doubles of #rref("EXACT-32"). Reject unencodable terms and duplicate headers or projections.

#table(columns: (27%,1fr),
  table.header([Operator],[Visit order (others: children from left to right, then condition, test or keys)]),
  [Patterns],[Translate Q as in #cite("SPARQL12-QUERY") §18 with triple patterns in source order. Visit subject, predicate and object, and join from left to right.],
  [VALUES],[Header, bound cells rowwise],
  [Paths],[Subject, object, expansion (inverse swaps endpoints)],
  [Sequence],[Intermediate, left, right],
  [Negated set],[Predicate, exclusions],
  [Closure],[Endpoints, edge without outer variables],
  [Project],[Variable list, child. Outer bindings do not enter. Reject any outer variable in the projection or its child.],
  [Extend],[Child, target (new to child and outer scope), expression],
  [Group],[Child, grouping variables, each aggregate output then its operand],
  [Construct],[Child, template in component order with separate blank indices],
)

Visit expressions left to right, adding child schemas to the outer scope. If EXISTS or NOT EXISTS filters two joined scans, visit the in-scope variables of its basic graph pattern first. If none occurs only on the right, filter the left scan without changing the charge.

Derive the access plan solely from QR (#col("COL-30"), #mreq("VCQ-DAT-4")). Combine the page sets of all nodes and nested expressions with the #col("COL-13") fields for requested checks. Include page 0 where #col("COL-36") requires it.

#table(columns: (35%,1fr),
  table.header([Scan],[Data read]),
  [Fixed GRAPH],[Issuer graph only (#mreq("VCQ-DAT-3"))],
  [Constant predicate of pages 1–10],[That page (#col("COL-26"))],
  [`INDEXED3`, default graph, other constant predicate],[Its group in directory 1 (#col("COL-53"))],
  [`INDEXED3`, default graph, variable predicate and constant subject],[Its group in directory 0 (#col("COL-53"))],
  [Other algebra scans],[Page 0],
  [#rref("EXACT-10") Date case],[Date column],
)

#rid("EXACT-12") Compilation MUST reject excess with saturating arithmetic. Charge each node its bound plus the extra work. The #dfn[live bound] limits the rows that can be live at once. The capacity c of a scan is that of its page, or 8 for a directory group or a compacted scan (#rref("EXACT-53")). Each distinct predicate of compacted scans adds 4S times the capacity of page 0 to the work.

#table(columns: (28%,1fr),
  table.header([Quantity],[Limit or notation]),
  [Nodes],[96 including rewrites],
  [Rows],[8,192 potential occurrences per node],
  [Parameters],[256],
  [Work],[100,000 units],
  [Merge],[`(q+64k)S(S−1)/2≤100,000`, where q is the square of the capacity of page 0 if the plan reads it for more than compacted scans and otherwise 0, and k the number of distinct predicates of compacted scans],
  [Artifact],[128 MiB in the encoding of #rref("EXACT-18")],
  [a,b and a′,b′],[Bounds and live bounds of the children],
  [w,n],[Output width, and the bound of an expression (normally a)],
)

#table(columns: (23%,18%,21%,1fr),
  table.header([Operator],[Bound],[Live bound],[Extra work]),
  [Scan (default, variable GRAPH, fixed GRAPH)],[cS, max(c,S), S],[As bound],[0],
  [Basic graph pattern],[≥S],[As bound],[0],
  [VALUES],[Row count],[Row count],[0],
  [Join, OPTIONAL],[ab, ab+a],[a′b′, a′·max(b′,1)],[Tests of OPTIONAL with n=ab],
  [UNION],[a+b],[a′+b′],[0],
  [MINUS, semi-join],[a],[a′],[ab],
  [Unary operators],[a],[a′],[Order adds 16a² per key and DISTINCT ⌊a²·max(w,1)/2⌋.],
  [Slice with OFFSET o and end o+l],[a],[min(a′,o+l)−min(a′,o)],[If the Slice selects (#rref("EXACT-47")), add `(1+q)` times a² (times a for LIMIT 1 without OFFSET), with q the 0, 5 or 14 words of #col("COL-49") keys compared, or 0, 6 or 16 words with S>1, which adds an identity to each key. If only the number of rows is observed and a live row can be omitted, add a plus the rows kept, or 0 for `LIMIT 0`. DISTINCT and the release of an ordered result that compare such keys without a Slice add a²(1+q).],
  [GRAPH (fixed, variable)],[a, (S+1)a],[I, I+S·N],[Child work scaled likewise],
  [Group],[b=1 without keys, otherwise b=a],[1 without keys, otherwise a′],[ab, a² per DISTINCT and per aggregate ab times 1, or 8 for SAMPLE, 32 for MIN and MAX (96 with quantity keys, or 112 if also S>1) or 129+8a for GROUP_CONCAT],
  [Construct (t≤32 triples)],[at],[a′t],[4a²t over Slice, then DISTINCT],
  [Release (root bound a)],[—],[J],[J·r+m·σ],
  [Release of #rref("EXACT-48")],[—],[J],[`TEXTMAP1` adds a (128a for views 10 and 11). `IRIPATH2` adds a(s+Jv) for v candidate words and s=50 selectors with an authority or 5 without. Products add 250aJ, and `?x * ?x` a further 1,920a.],
  [Expression, test, IN item, ordered comparison, binary arithmetic],[n],[—],[max(n,1), n, n, 40n, 24n],
  [EXISTS],[n],[—],[Multiply nested work by max(n,1).],
)

I and N recompute the live bound of the body, with the live bound of each node as a maximum. For I a scan counts S, or 0 if its constant predicate is not `vcq:verifiedIssuer`. For N it counts its capacity c.

J is the lesser of `maxResultSize` and the live bound of the root for SELECT and CONSTRUCT, and 0 for ASK. Refuse J above 256. If a CONSTRUCT query reads a page or contains GRAPH, also refuse `J·(576+max(1152,128+6p))>131,072`, where the longest parameter has p bytes in N-Triples syntax. An answer of more than J rows is refused, never shortened. For a query that reads neither a page nor GRAPH this happens at compilation.

In the release row, r is the number of words in a record (#rref("EXACT-37")). For ASK and the products and `IRIPATH2` rows of #rref("EXACT-48"), m is 0. Otherwise m is 1, plus 1 for a plain release with S=1, plus 1 for an ordered release, plus W, or 2W with three words per cell. A `TEXTMAP1` release has W=1. σ is the lesser of `aJ−J(J+1)/2` and the number of comparators of Batcher's merge exchange for a items (#cite("TAOCP3"), Algorithm 5.2.2M).

With a wide schema word, compile an ASK over only a basic graph pattern of at least two triple patterns as follows.

+ List the scans in source order.
+ Find the first part i, and for it the first other part j that contains every variable shared by i and any other part. Replace both by an appended semi-join, the rows of j that agree with a row of i.
+ If there is none, replace the first two parts by their appended join. Repeat from step 2 until one part remains.

#rid("EXACT-13") Compilers MUST restrict expressions to these forms and drop these parts.

#table(columns: (24%,1fr),
  table.header([Expression],[Dropped part]),
  [IF],[The branch excluded by a boolean literal as condition],
  [AND, OR],[The right operand if a literal on the left decides the result],
  [COALESCE],[All arguments after the first constant or guaranteed bound variable, and the COALESCE itself if only this argument remains of several],
  [ORDER BY],[All keys if only the number of rows is observed, which holds for the body of ASK or EXISTS and the input of a group without keys and with only `COUNT(*)` without DISTINCT. It extends down through Project, REDUCED, DISTINCT, BIND of a variable and Slice, but not through a Slice below DISTINCT.],
)

Dropped parts allocate no parameters but number variables, count for step 3 of #rref("EXACT-9") and MUST pass the same checks under a separate limit of 100,000 work units.

A variable is #dfn[guaranteed bound] exactly in a triple pattern that contains it, in a VALUES table without UNDEF in its column, after BIND of a constant or of a guaranteed bound variable, and above such a pattern through FILTER, ORDER BY, Slice, DISTINCT, BIND and a Project that keeps it.

Operands are variables, IRIs, literals and tests as values. Tests are the effective boolean value (EBV), BOUND(variable), sameTerm, comparisons, IN and NOT IN (≤32 alternatives), NOT, AND, OR, EXISTS and NOT EXISTS. The other operators are IF, COALESCE, `+ - * /`, unary signs (compile `−x` as `0−x` with an integer zero) and these functions.

#table(columns: (23%,13%,1fr),
  table.header([Extra work],[Arity],[Functions]),
  [n],[1],[isIRI, isBlank, isLiteral, isNumeric],
  [32n],[1],[ABS, ROUND, FLOOR, CEIL, YEAR, MONTH, DAY, HOURS, MINUTES, SECONDS, TZ, TIMEZONE, xsd:integer, xsd:boolean],
  [128n·arity],[1],[STRLEN, LCASE, UCASE, STR, LANG, DATATYPE],
  [128n·arity],[2],[CONTAINS, STRSTARTS, STRENDS, STRBEFORE, STRAFTER],
  [128n·arity],[2–3, 1–8],[SUBSTR, CONCAT],
  [256n],[1, 2],[ENCODE_FOR_URI, LANGMATCHES],
  [256n],[2],[REGEX as containment, prefix (`^`) or suffix (`$`) of a simple literal of ≤12 ASCII alphanumerics, spaces, underscores or hyphens],
  [96n],[3],[REPLACE of one character by one character from that alphabet],
  [Special],[2],[STRLANG with a constant tag of ≤12 bytes, encoded as an empty tagged literal parameter],
  [Folded],[2],[STRDT of a simple literal and a constant datatype IRI except rdf:langString],
  [Folded],[1],[IRI (absolute) and SHA256/384/512 of simple literals],
)

#table(columns: (41%,1fr),
  table.header([Direct operand],[Excluded inputs]),
  [Arithmetic, EBV, IN, value comparisons],[Family 9 literals (also 8 and 11 for ordering)],
  [Ordinary calls except isIRI, isBlank, isLiteral],[Family 9 literals],
  [Ordinary calls except type tests and DATATYPE],[Family 8/11 literals],
  [STR],[All constants except simple or tagged text and IRIs within 12 bytes],
  [ORDER BY constants],[IRIs over 30 bytes and families 8,9,11,14],
)

Ordinary calls are all functions above except Special and Folded. Except in #rref("EXACT-48") and result tables (#rref("EXACT-49")), reject family 9 literals with an XSD datatype, including every `xsd:double`, as operands, VALUES cells, BIND terms, endpoints of zero-length paths and CONSTRUCT template terms.

With DISTINCT or REDUCED, order keys of the outermost query are projected variables (#mreq("VCQ-REQ-25")). In a subquery a row takes its first position in the ordered input.

The operand of MIN and MAX MUST be a grouping key or one of these variables.

+ A column of canonical `xsd:integer` literals in the integer range (#rref("EXACT-14")) in a VALUES table under any filters
+ A column of `xsd:boolean` literals in a VALUES table, if the grouped pattern is a public pattern
+ The object of one `NUMERIC4` default-graph triple pattern on page 2, 6 or 7 under any filters, with a different variable as subject
+ The subject of one default-graph triple pattern with a constant predicate under any filters, except on pages 2–4 with `LICENCE3`
+ The object of such a pattern on page 1 with `NUMERIC4` or on page 5 with a wide schema word

#rid("EXACT-14") Admission MUST reject Q if domain analysis fails. Take the union of possible types and the maximum widths through all operators. Filters never narrow domains. Scans start from the import limits (#col("COL-40"), COL Table 3).

Let U=10¹⁸. Reject numeric domains whose scaled magnitude exceeds 2¹²⁵−1 or whose written scale exceeds 18. Signed inputs start at (2⁹⁶−1,18) for `LICENCE3`, otherwise (2¹²³−1,18).

#table(columns: (49%,1fr),
  table.header([Operation on (a,i),(b,j)],[Bound]),
  [Addition, subtraction],[(a+b,max(i,j)). Add 65,536U to the magnitude if the result can be an overflow double.],
  [Multiplication],[(min(a⌈b/U⌉,b⌈a/U⌉),i+j)],
  [Division],[(a·10ʲ,18)],
  [ABS, unary plus],[(a,i)],
  [ROUND, CEIL, FLOOR],[(⌈a/U⌉·U,0)],
  [Numeric and boolean casts],[(max(a,U),0), limited to the integer range for `xsd:integer`],
  [SECONDS],[(60U,3)],
  [Other time components],[(9999U,0)],
  [STRLEN],[(12U,0)],
  [COUNT],[(nU,0)],
  [SUM],[(na,i)],
  [AVG],[(a,18) after checking (na,i) and n≤8,192],
)

The #dfn[integer range] is −2⁶³ to 2⁶³−1. Refuse SUM and AVG of integers if n times the largest magnitude leaves it. An #dfn[overflow double] (#rref("EXACT-32")) permits only comparisons with integral peers of magnitude at most 2⁵³ and at most 31 further additions or subtractions.

#table(columns: (24%,1fr),
  table.header([Domain],[Rule]),
  [Text],[Inputs and outputs of text functions have ≤12 UTF-8 bytes each for text and tag. These functions, casts and DATATYPE exclude possible family 9 operands. These are all objects except those of `schema:birthDate`, page 5, pages 1–4 under `LICENCE3` and pages 1, 2, 6 and 7 under `NUMERIC4`. Case conversion requires ASCII. STR excludes typed inputs and takes max(text,IRI). URI encoding triples lengths and CONCAT adds them. Casts exclude strings.],
  [GROUP_CONCAT],[Exclude typed and IRI inputs. Require separator≤12 and `n·text+max(n−1,0)·separator≤12` bytes.],
  [Order],[Require text inputs as above and exclude durations. Sorting and extrema require IRIs ≤30 bytes, except, with S=1, ORDER BY keys that are subjects of `NUMERIC4` scans with #col("COL-49") subject keys. MIN and MAX forbid possible blanks.],
  [Blank],[Possible for graph variables, template blanks, variable endpoints of a zero-length path, and subjects and objects of triple patterns except those of pages 2–4, of pages 1, 6 and 7 under `NUMERIC4` and objects of page 5 and `schema:birthDate`. COALESCE and IF inherit it from operands.],
)

#rid("EXACT-53") #dfn[Data conditions] are requirements on the data that take the place of compilation rules. For a query that reads credential data or GRAPH, both parties MUST find the conditions that Q needs as follows.

+ Compile Q without conditions.
+ If this fails, compile Q again. Each rule in the table, except that of `few-rows`, that the domains break is replaced there by the condition of its row, and domain analysis assumes this condition from that point on.
+ If both fail or the artifact for the shape of the request exceeds its limit (#rref("EXACT-12")), run steps 1 and 2 once more with compacted scans. This attempt fails if Q has no such scan or the new artifact also exceeds the limit. The size of the artifact counts in this step alone.

A #dfn[compacted scan] is a scan outside fixed GRAPH with a constant predicate for which #rref("EXACT-11") gives page 0. It reads only the rows of page 0 with this predicate. Q needs the conditions used in the compilation that these steps accept, and `few-rows` if it has compacted scans. Refuse an entry whose `dataConditions` differ from them.

#table(columns: (17%,38%,1fr),
  table.header([Condition],[Rule replaced],[Requirement on the data]),
  [`few-rows`],[The capacity of page 0 in compacted scans],[The credential of every live slot has at most 8 statements with each predicate of a compacted scan.],
  [`no-blank-key`],[Possible blanks in the keys of an ORDER BY of more than one row, in the columns of rows that a Slice cuts or the parties sort themselves (#rref("EXACT-46")) and in the operands of MIN, MAX and SAMPLE],[None of these values is a blank. For SAMPLE only the chosen value counts.],
  [`short-iri`],[The limit of 30 bytes on IRIs as keys of ORDER BY, MIN and MAX],[No such key is an IRI above 30 bytes.],
  [`short-text`],[The limit of 12 bytes on inputs and outputs of text functions, `<`, `>`, `<=`, `>=`, GROUP_CONCAT and keys, and the exclusion of family 9 there. The second and third argument of SUBSTR keep both rules.],[All these texts have at most 12 bytes, and none of these values is in family 9.],
  [`total-range`],[The bounds on SUM and AVG],[The total of each group, after DISTINCT and before the division of AVG, has a scaled magnitude below 2¹²⁵. It lies in the integer range if all its inputs are in family 3. SUM returns the exact total, in family 10 if an input of family 3 is outside the integer range.],
)

The relation MUST enforce `few-rows` for all live slots, even if evaluation reads none of these rows. If only compacted scans read page 0, recompute its root over all rows and `n` and apply the other rules for its rows (#col("COL-26"), #rref("EXACT-50")) to those that the scans keep. The relation MUST enforce the other requirements for the operands that evaluation reads in live rows, where IF and COALESCE read only the branch that they select. A Slice is checked on its whole input. If the data does not meet a condition, H MUST refuse as for any other failure of Create 8.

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

Compile `+` over a `?` or `*` path as `*`. Reject other nullable children of `+` and nullable repetitions with outer endpoints. Let e and e′ be the bound and live bound of the edge and c the schema capacity inside GRAPH, or S times that capacity otherwise. A zero-length path between variables requires page 0 outside fixed GRAPH.

#table(columns: (30%,16%,1fr,1fr),
  table.header([Endpoints],[Limit],[Bound, live bound],[Extra work (zero length adds)]),
  [One constant or parameter],[e≤32],[e and e′, plus 1 each with zero length. Two constants have live bound 1.],[e²(e+2), or 2e² for `?` (0)],
  [Two variables],[e≤8],[256 for 16 vertices, plus 2c+1 with zero length. The live bound is the same.],[320e+4096 (2c²)],
  [One repeated variable],[e≤8],[16 and e′ without zero length, 2c+1 for both with it],[320e+4096 (2c²)],
)

#rid("EXACT-16") Key reuse MUST preserve shape. Recheck admission for every request.

#table(columns: (24%,1fr),
  table.header([Shape test],[Fields]),
  [Required],[S, hidden mode, holder/status/SELECT presence, `pseudonym` presence, `signedStatus` with or without a suspension list, ordering, output indices, J, parameter count, which parameters are IRIs, blank-capable result columns and label capacity (#rref("EXACT-37")), and the data conditions (#rref("EXACT-53"))],
  [Program],[Schema word and shared specialized shape, or full indexed tree including pages, UNDEF positions, directions, separators and cuts],
  [Ignored],[Names, spelling, parameter values, minimum-selection flag, and a public tail (#rref("EXACT-52")), with which the fields above are those of its core],
)

== Order and schema-specific results <sec-exact-order>

#rid("EXACT-46") Admission MUST establish one total order of rows wherever an ordered result, a Slice or an inline GROUP_CONCAT depends on row positions. Compare ORDER BY keys first and then the #dfn[encounter order], which only these cases and patterns of at most one row define.

#table(columns: (37%,1fr),
  table.header([Rows],[Encounter order]),
  [VALUES table],[Table position, preserved by FILTER, Project, Extend and DISTINCT],
  [`NUMERIC4` default-graph scan of page 2, 6 or 7 under FILTER, Extend, Project and DISTINCT],[Quantity key, then subject key unless a sort key is the subject. With S>1 the unscoped identity of the term follows each key.],
  [Complete SELECT result, also with DISTINCT, of one default-graph scan with a constant predicate under FILTER, Extend and Project. It projects copies of the object, which cannot hold a blank, and otherwise only a subject that is a sort key.],[Unbound, then IRIs by code points, then literals. Canonical `xsd:integer` literals in 0…2³⁰−1 come last, by value. Compare other literals by N-Triples spelling. V compares the released terms.],
  [Every projected column is a sort key holding only IRIs, plain strings or unbound],[None, because tied rows are identical],
)

The last row takes precedence. DISTINCT keeps the least position.

If a projected variable can hold a blank (#rref("EXACT-14")), refuse a Slice that can keep a row and has an OFFSET or an end below the bound of its input. This does not apply if only the number of rows is observed or if an outermost Slice of a SELECT keeps at most one row.

If Q projects one variable that cannot hold a blank over an outermost ORDER BY with one key, both parties MUST prove the unordered result and sort R themselves in exactly these cases.

+ With `LICENCE3`, ORDER BY applies directly to one triple pattern with predicate `schema:birthDate`, whose object is the key and the projected variable.
+ With a wide schema word, the key and the projected variable are the same column of one triple pattern with a constant predicate, reached through FILTER, Project, copies (after #rref("EXACT-13")) and BIND of other variables. At most one BIND computes the column by STR, IRI, ENCODE_FOR_URI, CONCAT, STRLANG, STRLEN, UCASE, LCASE, isIRI, isLiteral, isNumeric or a cast to `xsd:integer`, `xsd:boolean` or `xsd:decimal`.
+ With a wide schema word, Q has the unary form of #rref("EXACT-49").

#rid("EXACT-47") A Slice #dfn[selects] if it can omit a live row, can keep one and has a consumer that observes more than the number of rows (#rref("EXACT-13")). It MUST then satisfy both conditions.

+ #rref("EXACT-46") defines the total order of its input.
+ The pattern below its DISTINCT, Project and ORDER BY is a public pattern, or an ORDER BY key of the same SELECT #dfn[varies].

#note[Condition 2 is not needed for soundness. It refuses pages whose order is constant by accident, because storage order would choose their members.]

Decide condition 2 from the syntax of Q. A variable or expression varies, is #dfn[fixed] to one term or is #dfn[value-fixed] to one value of any spelling. Constants are fixed, and variables without a binding in scope are fixed as unbound. A status is #dfn[known] if Q determines the term or value.

#table(columns: (21%,1fr),
  table.header([Pattern],[Status of a variable]),
  [Triple pattern, path],[Varies],
  [VALUES, UNION],[Fixed if all rows or both arguments give the same known term or none, value-fixed if they give equal known values, otherwise varies],
  [BIND],[For the target, that of the expression],
  [Join],[If both arguments contain it, the known status of one that binds it, otherwise varies if it varies in one],
  [OPTIONAL],[That in the left argument if this gives a known term or a number or if the right never binds it, otherwise varies],
  [Variable GRAPH],[Known statuses remain. All other variables vary.],
  [Group],[Keys keep theirs. Aggregates are fixed if all keys are or there are none. Otherwise MIN, MAX and SAMPLE have that of their operand, and the others vary.],
  [Others],[That in the first argument],
  [Live bound ≤1],[Fixed in every pattern],
)

First replace each variable by the constant or variable that it copies. FILTERs also fix variables, by the conditions below alone. A FILTER acts on its whole chain of FILTER, BIND, Project, DISTINCT, ORDER BY and Slice operators, including a BIND below it. A Slice with live bound at most 1 ends the chain.

+ For constants c and d of equal value, `sameTerm(?v,c)` fixes `?v`. `?v=c`, `?v IN (c,d)` and `?v>=c && ?v<=d` make a number, boolean, date or dateTime value-fixed and fix other terms.
+ AND collects the conditions of its operands. OR keeps those that both contain. NOT exchanges AND with OR, `=` with `!=`, `<` with `>=` and `>` with `<=`.
+ If BIND assigns a test to `?b`, `?b` or `?b=true` fixes `?b` and adds the conditions of the test, and `!?b` or `?b=false` those of its negation.

#table(columns: (30%,1fr),
  table.header([Expression],[Status (varies in all other cases)]),
  [IF, AND, OR, COALESCE],[That of the operand that known operands select. COALESCE skips operands known to be unbound and ends at the first that is known, a number or guaranteed bound. Otherwise fixed if all remaining operands are.],
  [BOUND],[Fixed unless its variable varies and is neither a number nor guaranteed bound],
  [EXISTS],[Fixed if all variables of the row in its pattern are],
  [Comparisons except sameTerm, IN, EBV],[Fixed if no operand varies],
  [Arithmetic, ABS, ROUND, FLOOR, CEIL, type tests, casts],[Fixed if all operands are, and for a type test of a number. Value-fixed for a number times a known zero, or if no operand varies and the result is in the integer range.],
  [Others],[Fixed if all operands are],
)

A #dfn[number] here is the object of a `NUMERIC4` triple pattern on page 2, 6 or 7, a COUNT, a VALUES column of numeric literals, a variable that is a number in both arguments of a UNION, MIN, MAX or SAMPLE of a number, a copy of a number, or ABS, ROUND, FLOOR, CEIL, `+`, `−` or `×` of numbers.

#rid("EXACT-48") With a wide schema word, compilation MUST also accept SELECT queries without DISTINCT or Slice that project one listed expression over one default-graph triple pattern with a constant predicate. `?x` is the object of page 5 (`schema:name`) unless the table says otherwise. Strings `s` have at most 128 bytes.

#table(columns: (13%,1fr,36%),
  table.header([Schema word],[Expression],[Released cell]),
  [Any wide],[STR(?x) for the subject of pages 2–4, with `NUMERIC4` also for the subject of pages 1, 6 and 7 and the object of page 1. ENCODE_FOR_URI(?x), STRLANG(?x,s), and CONCAT of `?x` once and at most seven constants of at most 128 bytes in total],[Identity of the unique `?x` that yields the result],
  [Any wide],[STR(?x), xsd:string(?x), STRDT(?x,xsd:string), LANG(?x)],[Identity of `?x`, or of the empty string for LANG],
  [`NUMERIC4`],[`?x * ?x`, or `?x` times a finite `xsd:double` constant, for the object of pages 2, 6 and 7],[Three words: result family (15 for any `xsd:double`), least and greatest signed scaled operand (magnitude for `?x * ?x`) that yields it],
  [`TEXTMAP1`],[UCASE, LCASE, STRLEN, IRI without BASE, casts to `xsd:integer`, `xsd:boolean`, `xsd:decimal`, `xsd:double`, `xsd:float` and `xsd:dateTime`],[View entry of the result (#col("COL-51"))],
  [`TEXTMAP1`],[STRSTARTS, STRENDS, CONTAINS and LANGMATCHES with `s`, REGEX with a pattern free of `\ ^ $ . | ? * + ( ) [ ] { }` after removal of one leading `^` or one trailing `$`, REGEX of one ASCII letter except i, k and s, optionally followed by `+`, with flag `i`],[Boolean word],
  [`TEXTMAP1`],[STRBEFORE(?x,s), STRAFTER(?x,s), SUBSTR(?x,1,n), REPLACE of one ASCII alphanumeric by one ASCII character except `$` and `\`],[`P(TXTRES01,b)`, where b lists the five words of the result under #col("COL-51") view 11 for STRAFTER and view 10 otherwise],
  [`IRIPATH2`],[IRI(?x) with a BASE of at most 256 bytes, which without an authority has at most one `/`, at the start of its path],[Candidate words of #col("COL-52")],
)

Only the first two rows permit filters below the BIND and a constant in the position of the triple pattern without `?x`. A final ORDER BY on the output is permitted only for the functions of the first row, UCASE, LCASE, STRLEN, IRI without BASE and casts to `xsd:integer`, `xsd:boolean` and `xsd:decimal`.

== Queries without credential reads <sec-exact-closed>

#rid("EXACT-49") A SELECT query that reads neither credential data nor GRAPH MUST have the unary form (first five rows) or the table form. Canonical integers lie in the integer range (#rref("EXACT-14")).

#table(columns: (18%,1fr),
  table.header([Part],[Rule]),
  [Modifiers],[Project of at most 16 variables, optionally under DISTINCT and over an ORDER BY whose only key is the single projected variable. With ORDER BY a Slice can follow.],
  [Body],[FILTER, BIND, Project, DISTINCT and Group over the empty pattern or one VALUES table of at most 256 rows and 16 columns],
  [Sort key],[Bound cells are all canonical integers or all `xsd:string` literals. This applies to the VALUES column if only FILTER and DISTINCT lie below ORDER BY, which a Slice requires, and otherwise to the result.],
  [Aggregates],[`COUNT(*)` and COUNT of a constant. Directly over VALUES columns without UNDEF also COUNT of any terms, MIN and MAX of canonical integers, and SUM and AVG of these or of `+`, `−`, `×` and signs over them. DISTINCT is allowed. The magnitudes of a summed column, or the row count times the magnitude of an expression at the largest magnitude of each column, are at most 2⁶³−1 in total.],
  [Expressions],[Those of #rref("EXACT-13") except EXISTS. With a wide schema word also casts to `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:string` and `xsd:dateTime`, computed arguments of IRI and STRDT, computed tags of STRLANG, and the REGEX and REPLACE patterns below. The operand, arity and size limits there and in #rref("EXACT-14") apply only to algebra.],
  [Table form],[VALUES, joins, UNION, MINUS, OPTIONAL without a filter, Project of at most 16 variables, DISTINCT, REDUCED, Slice, BIND of a variable, and Group with `COUNT(*)`, MIN and MAX of `xsd:boolean`, and SAMPLE and GROUP_CONCAT of a VALUES column without UNDEF. Above such a MIN or MAX also FILTER sameTerm of a variable and a literal, and BIND of a canonical integer],
)

```
pattern    = ["^"] *(atom [quantifier]) ["$"]
atom       = "." / "[" 1*(alnum / alnum "-" alnum) "]" / "(" 1*alnum ")" / other
quantifier = "?" / "*" / "+" / "{" n ["," [n]] "}"          ; n at most 128
```

`alnum` is an ASCII letter or digit and `other` any character that #rref("EXACT-48") permits. A range ascends within digits, capitals or small letters, and a second count is not below the first. The only flag is `i`, which requires ASCII patterns whose characters and ranges contain no i, k or s in either case. REPLACE requires a pattern that cannot match the empty string and a replacement without `$` and `\`.

Compile the table form, and every query under `LICENCE3`, as algebra. With a wide schema word, compile the unary form as follows. The #dfn[result table] is a VALUES table of the result in encounter order, with groups in the order of their first row.

+ If Q has ORDER BY, grouping keys or a REGEX or REPLACE pattern beyond #rref("EXACT-13"), try the algebra first. Unless grouping keys are the only reason, use it if it succeeds, and refuse if its evaluation differs from the result of Q. If it fails, refuse a query with a Slice or grouping keys.
+ In all other cases use the result table. With ORDER BY its bound rows follow the result, and its unbound rows keep the positions of the unbound inputs. Its parameters are its bound cells in row order or, if there are more than 256, its distinct terms in order of first occurrence (at most 256).

== Public tails <sec-exact-tail>

#rid("EXACT-52") A #dfn[public tail] consists of the last operators of a query. Compilation MUST split a SELECT query into a tail and a #dfn[core] by the steps below if it reads credential data or GRAPH, its outermost operator is a Project of at most 16 distinct variables and #rref("EXACT-46") does not make the parties sort R themselves. An expression #dfn[qualifies] if #rref("EXACT-49") permits it for a wide schema word and all variables in it, also in BOUND, are projected. A tail evaluates its expressions under #rref("EXACT-49").

+ The tail takes the ORDER BY directly below the Project, if there is one. Each of its keys has to qualify.
+ The tail then takes the BINDs, including SELECT expressions, that follow directly, from the top down, up to the first whose variable is not projected or whose expression does not qualify. The rest of the pattern is the #dfn[core pattern].
+ The core is the SELECT of the projected variables that no BIND of the tail defines, in their order, over the core pattern.
+ The tail holds at least one operator. Its BINDs define distinct variables that are not in scope in the core pattern. These and the variables in scope there number at most 16.
+ The core compiles without a release of #rref("EXACT-48"), and no core column that the tail reads can hold a blank (#rref("EXACT-14")).
+ If the tail has an ORDER BY, every core column that can be bound is itself a key and either holds only IRIs and plain strings or is the output of a COUNT that reaches the projection only through Project, FILTER, BINDs that copy it and any BINDs of other variables. Every column counts as able to be bound except one whose variable is not in scope, a VALUES column without a bound cell, and a copy or union of such columns.
+ No term in the evaluation of the tail can exceed 16,384 bytes, and its work added to that of the core is at most 100,000 units, both under Appendix F.

If a step fails, compile the query without a tail. The artifact and presentation limits apply after this choice, and an excess refuses the query. With a tail the program, J, the label capacity, the release words and #rref("EXACT-38") are those of the core. The #dfn[core result] is the canonical result of the core under #rref("EXACT-36") without an order. H MUST obtain R by evaluating the tail on the core result. V MUST remove the columns that the tail defines from R, take the canonical form of the remaining columns as the core result, evaluate the tail on it and refuse any difference from R.

Without an ORDER BY, #rref("EXACT-36") orders the rows of R. With one, its keys do in public order (#rref("EXACT-36")), and rows that tie on all keys are identical.

== Proof representation <sec-exact-proof>

#rid("EXACT-17") Implementations MUST use checked arkworks 0.6.0 compression. Verify ranges, curve, subgroup, complete consumption and identical re-encoding. Subscripts identify groups.

#table(columns: (28%,1fr),
  table.header([Object],[Encoding]),
  [BN254 point],[Little-endian x (32 bytes per component, c0 first)],
  [Last byte, bits 7,6],[`y>−y` (compare c1 first), infinity (zero x and sign). Reject if both bits are set.],
  [Vector prefix],[Little-endian 64-bit element count],
  [`proof.proofValue` (#mreq("VCQ-DOC-8"))],[With `pseudonym`, start with n as a word (#rref("EXACT-55")). Encode nonidentity points `π_A,π_B,π_C` in G1, G2 and G1 respectively (32+64+32=128 bytes).],
  [Unprepared VK],[α₁,β₂,γ₂,δ₂, vector IC (G1 points for 1 and each of the ℓ public inputs `x₁…x_ℓ` of #rref("EXACT-42")). Require nonzero γ₂ and `IC[1]…IC[ℓ]`.],
)

== Setup and EstablishKey <sec-exact-key>

#rid("EXACT-18") Setup MUST compile local rank-one constraints for the relation using `LibsnarkReduction` on v variables (1, `x₁…x_ℓ`, private assignments). Append ℓ+1 rows, each selecting one of `1,x₁…x_ℓ` in A alone. Zero-pad and interpolate A,B,C columns over the arkworks general domain of size N for constraints+ℓ+1. Sample independent cryptographic secrets α,β,γ,δ,τ with τ outside that domain. At τ compute aᵢ,bᵢ,cᵢ, `Z=τ^N−1` and `tᵢ=βaᵢ+αbᵢ+cᵢ`. Destroy secrets.

The relation multiplies both sides of the equation between its result and the public answer by the profile string, read as a big-endian integer, so matrices of different profiles differ. The profile does not fix the matrices. If those of H and V differ, the artifact fails #rref("EXACT-19") and H MUST refuse the entry. The #dfn[matrix digest] `SHA("sparq/exact-g16/matrices/v2"‖u64(ℓ+1)‖u64(v)‖u64(N)‖bytes)` identifies the matrices.

+ Take the matrices A, B and C as setup uses them, without the appended rows.
+ Write the number 3 and then each matrix as its row count and rows, and each row as its count of nonzero entries and these entries in increasing column order. An entry is its coefficient and its zero-based column.
+ Write numbers, counts and columns as 64-bit and coefficients as 256-bit little-endian integers.

#table(columns: (28%,1fr),
  table.header([Artifact order],[Encoding with `[x]ⱼ` denoting generator multiplication]),
  [Header],[`u8(S)‖u8(holderPresent+2·p+4·c)‖u8(flags)` #linebreak() `‖u16(queryBytes)‖u16(limit)‖query`. Use template source and limit max(1,J) for algebra (#rref("EXACT-12")). Set length and limit to zero for specialization. p is 1 with `pseudonym`, else 0. c adds 16 for `few-rows` and 1, 2, 4 and 8 for the other data conditions in the order of #rref("EXACT-53"). `flags` adds 1 for `statusPolicy` or a signed suspension list, 128 for `signedStatus`, 2 for the linkable method, 8 for the Credential subject age case and 0, 4, 16, 32, 64 or 80 for the schema words in COL Table 3 order.],
  [Proving key],[VK (`ICᵢ=[tᵢ/γ]₁` for i=0…ℓ), β₁,δ₁],
  [Query vectors],[`A₁=[aᵢ]₁,B₁=[bᵢ]₁,B₂=[bᵢ]₂` (length v each), `H₁=[τ^j·Z/δ]₁` (j=0…N−2), `L₁=[tᵢ/δ]₁` (i=ℓ+1…v−1)],
  [Auxiliary],[Vector `Tᵢ=[τ^i]₁` (i=0…N), `D=[τ]₂,E=[τ^N]₂`],
)

#rid("EXACT-19") Importers MUST cap artifacts at 128 MiB before hashing, round-trip all bytes, check lengths, refuse undefined flags and recompile nonempty templates as algebra at header bounds. After decoding, draw independent uniform 128-bit coefficients: a vector z of length N, a vector w of length v and a scalar y. Angle brackets denote linear combinations, and z′ is the first N−1 entries of z.

#table(columns: (22%,1fr),
  table.header([Check],[Identities for generators g, g₂ and pairing e]),
  [Powers],[`T₀=g,T₁≠0,T_N≠g`],
  [Nonzero],[`α₁,β₁,β₂,γ₂,δ₁,δ₂,D,E,IC[1]…IC[ℓ]`],
  [Exponents],[`e(β₁,g₂)=e(g,β₂)`, `e(δ₁,g₂)=e(g,δ₂)`, `e(T₁,g₂)=e(g,D)`, `e(T_N,g₂)=e(g,E)`],
  [Recurrence],[`e(〈z,T[1…N]〉,g₂)=e(〈z,T[0…N−1]〉,D)`],
  [Matrices],[Multiply local matrix M by w. Append w₀…w_ℓ for A only. Zero-pad to N, apply the inverse transform and combine with `T[0…N−1]` to obtain `F_M`. Check `〈w,A₁〉+y〈w,B₁〉=F_A+y·F_B`.],
  [Groups],[`e(〈w,B₁〉,g₂)=e(g,〈w,B₂〉)`],
  [Quotients],[With w′ the entries 0…ℓ and w″ the others, require `e(〈w″,L₁〉,δ₂)·e(〈w′,IC〉,γ₂)=e(〈w,A₁〉,β₂)·e(α₁,〈w,B₂〉)·e(F_C,g₂)`.],
  [Vanishing polynomial],[`e(〈z′,H₁〉,δ₂)=e(〈z′,T[0…N−2]〉,E−g₂)`],
)

#rid("EXACT-20") EstablishKey MUST match compiled shapes and VK digests. V MUST use its checked setup or register against an independent whole-artifact SHA pin from trusted setup records. H MUST cache only by whole-artifact SHA and recheck the VK pin.

== Order, GraphName and the issuance link <sec-exact-dataset>

#rid("EXACT-21") H MUST apply Answers Obtain (#msec("sec-profile-columns"), #col("COL-22")) with whole coverage and an authorized key.

#rid("EXACT-22") Order MUST preserve selection and agreement order in C. For the linkable method order C by increasing m (#col("COL-46")), also in Commit. Require `minCredentials≤n=|C|≤S` and authorize every live slot. Reject duplicate (issuer IRI, canonical graph SHA) pairs across all keys and salts.

#rid("EXACT-23") GraphName MUST return blank `g{f}_{i}`.

#table(columns: (23%,1fr),
  table.header([Component],[Value]),
  [f],[Lowercase hexadecimal `SHA(EXACTGN1‖h‖frame(methodIRI))`],
  [i],[Zero-based decimal slot index],
  [Identity of gᵢ in the relation],[i+1],
  [Source blanks],[`b{f}_{i}_{old}` where old is the canonical label without `_:`],
  [Default graph],[First occurrences of scoped triples (#col("COL-28") after hashing)],
  [GRAPH variable],[Credential graphs in slot order then `vcq:verifiedIssuers` even when empty],
)

#rid("EXACT-24") For each live slot the relation MUST open one enabled #rref("EXACT-41") row, recompute m (#col("COL-16")) and verify the issuer signature (#col("COL-17")). Detect duplicates by issuer class and both graph digest halves. Verify both signature roles under SIG-1 with their respective challenges and integer reduction `hash=e+qL<r`, `0≤e<L`, `0≤q≤7`.

#table(columns: (23%,1fr),
  table.header([Opening],[Authentication under #col("COL-25")–#col("COL-31"), #col("COL-35"), #col("COL-36"), #col("COL-38") and #col("COL-53")]),
  [Both programs],[Open the signed triple count, every planned page and planned directory groups, keys, name views and reference columns. Keep unread roots, date digests and subject dates opaque.],
  [Specialized ASK],[Open every date code for the Date case (#col("COL-27")) and the subject date for the Credential subject age case (#col("COL-36")).],
  [Padding],[Zero inactive slots through S except for required empty hashes, generator keys and identity nonces.],
)

== Credential checks <sec-exact-checks>

#rid("EXACT-25") For every live slot the relation MUST compare #col("COL-13") time codes. At t=`validityTime` require a start (`validFrom`, else `created`) with start≤t and, when present, `validUntil≥t` and `expires>t`. For `earliestCreated` require `created≥earliestCreated`.

#rid("EXACT-26") H MUST supply a private Schnorr signature on M (#col("COL-41")) at the first covered occurrence of each distinct holder key A=aG. Require a usable #col("COL-13") key per covered slot.

#table(columns: (27%,1fr),
  table.header([SIG-1 step],[Value]),
  [Message],[`M=P(EXACTHL1,h_hi,h_lo)`, the halves of the request digest h],
  [Nonce],[`z=P(EXACTHN1,a,M)`, `kₙ=z mod L`],
  [Retry on zero],[Use `kₙ=P(EXACTHN1,z,M) mod L` with unreduced z. A second zero precludes signing.],
  [Challenge],[`R=kₙG`, `e=P(EXACTHC1,R_x,R_y,A_x,A_y,M) mod L`],
  [Response],[`sₕ=(kₙ+ea) mod L`, so that `sₕG=R+eA`],
)

#rid("EXACT-27") H MUST supply validated snapshots (#mreq("VCQ-CHK-6")). With `statusPolicy`, authenticate all entries and padding (#col("COL-14")). Enforce #mreq("VCQ-CHK-4") and #mreq("VCQ-CHK-5") with a path from a zero bit for every entry. Appendix E defines the snapshot digest and path.

#rid("EXACT-54") #dfn[Signed status] takes snapshots that the issuers sign. `signedStatus` MUST be an object with exactly `maxAgeSeconds` (u32) and `lists`, an array of 1–8 objects with exactly these members.

#table(columns: (27%,1fr),
  table.header([Member],[Value]),
  [`issuer`],[Zero-based position of a resolved row (#rref("EXACT-5"))],
  [`url`, `purpose`],[URL of the status list, and `revocation` or `suspension`],
  [`bits`],[Length l of the list, 131,072≤l≤2²⁰],
  [`asOf`, `expires`],[Unix seconds with `asOf<expires`],
  [`roots`],[Unpadded base64url form of the first ⌈l/19683⌉ nodes after five steps of the snapshot tree (Appendix E), as words in order. All later nodes there equal `fill₅`.],
  [`signature`],[Lowercase hexadecimal #sig("SIG-2") form of a signature by the key of the row under #sig("SIG-1") with label `ZKSIG_C1` on `P(EXACTSM1,I_hi,I_lo,schemaWord,digest,l,asOf,expires)`, with `I_hi,I_lo` and `schemaWord` of the row (#rref("EXACT-41"))],
)

Both parties MUST compute each `digest` from `url`, `purpose` and `roots` under Appendix E and refuse the entry unless all these conditions hold.

+ Every digest is nonzero and every signature verifies.
+ The lists ascend strictly by `issuer`, then `purpose` with `revocation` first, then the bytes of `url`.
+ Every resolved row has a revocation list.
+ Every list has `asOf≤from`, `until<expires` and `until−asOf≤maxAgeSeconds`.
+ Without a suspension list, the lists have at most 54 `roots` nodes in total.
+ `statusPolicy` and `inputCommitment` are absent and the method is not the linkable one.

These conditions take the place of #mreq("VCQ-CHK-6").

For each live slot the relation MUST enforce #mreq("VCQ-CHK-4") with the lists of its opened issuer row as the accepted snapshots, and require an entry with purpose revocation. Without a suspension list, it MUST require that this entry is the only one. H SHOULD refuse if it holds two valid signatures by one row for the same `url`, `purpose` and `asOf` with different digests, `bits` or `expires`. The #dfn[status words] are the following field elements.

#table(columns: (27%,1fr),
  table.header([Lists],[Status words]),
  [With a suspension list],[A pair (`issuer+1`,`digest`) per list, padded with zeros to 16 words],
  [Otherwise],[Five words per list, padded with zeros to 35 words, then the `roots` nodes of all lists in order, padded with zeros to 54 words. If a list has c nodes and f nodes precede them, its five words are `issuer+1+2⁸(f+1)+2¹⁶(f+c)` and the state `pi(EXACTSE1,1,u_hi,18·2⁶⁴)+(u_lo,1,0,0)`, with u the URL digest of #col("COL-13").],
)

#rid("EXACT-55") A #dfn[pseudonym] lets V recognize repeated use of one holder key in one scope. `pseudonym` MUST be an object with exactly `label` (1–128 characters from U+0020 to U+007E) and `uses` (integer, 1–255). Require `minCredentials≥1`, no `holderBinding` and a method other than the linkable one.

+ Compute `scope=SHA("sparq/exact-g16/pseudonym/scope/v1"‖frame(domain)‖frame(label))`.
+ H MUST show `domain`, `label` and `uses` to its user before approval and choose a use number j with `0≤j<uses`. H SHOULD count uses per key and scope.
+ H MUST send `n=P(EXACTNY1,a,split(scope),j)`. The relation MUST enforce this equation for private a and j with `0<a<L` and `0≤j<uses`, and that every live slot carries the holder key aG (#col("COL-13")).
+ V MUST run Accept (#mreq("VCQ-ALG-13")) on a store that also has an initially empty set N of pseudonyms. Its second step also raises `CHALLENGE_REPLAY_ERROR` if N contains n, and its third step also adds n to N. V MUST keep the elements of N.

Changes to `uses` leave the scope and N unchanged. Acceptance adds n to N whatever the answer is.

== Commit <sec-exact-commit>

#rid("EXACT-28") Commit MUST bind exactly the n ordered #col("COL-16") messages mᵢ of C. Store a fresh uniform scalar `0≤s<L` in 32 canonical big-endian bytes. For an agreed k reuse the saved order and opening.

+ For i=0,1,2 try u32 j from zero. Set `y=SHA("sparq/exact-g16/commit/v1"‖u8(i)‖u32(j))`. Skip j if y≥r or no curve point has that y. Choose the smaller x, multiply the point by eight and retain the first valid nonidentity subgroup point Bᵢ.
+ Compute the dataset digest `d=P(EXACTDS1,EXACTMS5,n,m₀,…,mₙ₋₁)`, with no messages when n=0. The linkable suites put `LINKMSG2` in place of `EXACTMS5` (#col("COL-32")). Split d into `(d_hi,d_lo)` and compute `K=sB₀+d_hi·B₁+d_lo·B₂`.
+ Encode k as K.y in 32 little-endian bytes with high bit `[K.x>−K.x]`. Require subgroup membership and exact round trip, allowing identity.

== The proof relation <sec-exact-relation>

#rid("EXACT-29") One witness MUST satisfy S1–S4 (#msec("sec-statement")) for the same C, D, checks, commitment, Q, complete R and public input. Each evaluation row has a partial mapping, with three zeros per unbound cell, and a live bit. Only live rows contribute.

#rid("EXACT-30") Evaluation MUST follow Answers Definition 2. EXISTS tests survival after outer substitution in the active graph. REDUCED keeps all duplicates. If the sides of a MINUS within EXISTS share an outer variable, refuse it unless it is the whole pattern, both sides are basic graph patterns and no outer variable in them can hold a blank (#rref("EXACT-14")).

#rid("EXACT-31") Repetition MUST refuse more than 16 distinct edge endpoints.

#rid("EXACT-32") Expressions MUST preserve true, false and error (#col("COL-29"), #rref("EXACT-39")). Term errors leave cells unbound. The EBV of a language-tagged string is an error (#cite("SPARQL12-QUERY") §17.2.2).

#table(columns: (25%,1fr),
  table.header([Operation],[Result]),
  [Comparability],[Compare signed values across families 3, 4 and 10 and overflow doubles, across families 12 and 13, and within each of families 5, 6 and 7. `<`, `>`, `<=` and `>=` give an error for other operands.],
  [Equality],[Require bound operands. sameTerm compares identities. `=` accepts identical terms and equal comparable values. It gives an error for two distinct literals if one is in family 9 or 14, and otherwise false.],
  [Arithmetic],[Compute `a+b,a−b,ab/U` exactly. Round `aU/b` to nearest, ties away from zero.],
  [Result family],[4 for division, priority 4,10,3 otherwise, unchanged for ABS. An integer outside the integer range counts as family 10.],
  [Integer overflow],[If `+`, `−`, `×`, unary minus or ABS on integers in the integer range leaves that range, round both operands to binary64, compute exactly and round to binary64, ties to even. The result is an overflow double. Later sums and differences with it follow the same rule.],
  [ROUND, FLOOR, CEIL],[Preserve integers and return family 10 for decimals.],
  [Cast to `xsd:integer`],[Truncate toward zero, with an error outside the integer range.],
  [Time components],[Local dateTime components as integers except SECONDS, which has family 4 for a written fraction and family 10 otherwise],
  [TIMEZONE],[Signed minute offset (family 14) or error without a zone],
)

An overflow double has value `V=v·U`, family 15 and identity `2²³⁶+7·2¹²⁶+V`. Its `xsd:double` spelling is the integer for magnitudes below 10¹⁵ and otherwise the shortest mantissa that reads back, with at least one digit after the point, then `E` and the exponent. Encode integral `xsd:double` parameters of triple patterns and result tables and integral released doubles with |V| below 2¹²⁵ and this spelling in the same way.

#rid("EXACT-33") Aggregates MUST ignore unbound arguments.

#table(columns: (26%,1fr),
  table.header([Aggregate],[Result]),
  [SUM, AVG],[Promote sums as addition. Divide by count for AVG using family 4 division.],
  [MIN, MAX],[Extrema by order key. Among equal `xsd:boolean` values take the first VALUES position for MIN and the last for MAX. Among equal quantities take the least #col("COL-49") quantity key for MIN and the greatest for MAX. Break other ties by unscoped identity in the same way.],
  [SAMPLE],[First eligible row of a VALUES column],
  [GROUP_CONCAT],[Lexical forms in VALUES order. DISTINCT keeps the first occurrence.],
)

Admit GROUP_CONCAT of a VALUES column under any filters and SAMPLE of one over a public pattern without outer variables. Otherwise admit either only when a group has at most one row or the operand is constant or a grouping key.

#rid("EXACT-34") Rank MUST count strictly preceding rows under lexicographic ASC/DESC keys. MIN, MAX and a Slice with LIMIT 1 and no OFFSET MUST compare the row that they select directly with each other live row of their input. For rank class Ri compute `key=i·2²⁴¹+offset`. The unscoped identity (#rref("EXACT-50")) of a live cell of family F with value V that ORDER BY, MIN or MAX compares MUST be `2¹²⁰+V` if F=7 and `2¹²⁰+V+F·2¹²⁵` if F>15.

#table(columns: (30%,38%,1fr),
  table.header([Rank class],[Terms],[Offset]),
  [R0, R1],[Unbound/error, blank],[0],
  [R2],[IRI],[Reversible payload],
  [R3–R6],[Numeric, boolean, dateTime, date],[2¹²⁶+value. For dateTime use 2¹²⁶+2·value, plus one if zoned.],
  [R7, R8],[Simple string, tagged string],[Value],
)

The offset of a live row MUST lie in 0…2²⁴⁰−1 unless the compiled program fixes that the key is no IRI. With S>1 it MUST lie in 0…2¹⁰⁸−1 for R7 and R8 and, if the program fixes that the key is no IRI, in 0…2¹²⁸−1, and the value of a live R4 row MUST be 0 or 1. With S=1, subject keys under #col("COL-49") replace the IRI offset.

#rid("EXACT-35") CONSTRUCT MUST allocate fresh template blanks per solution. Break ties by one bit per template triple in template order, 1 if the triple is produced, and by variable identities, using zeros on failure.

#rid("EXACT-50") The relation MUST treat signed cells as this table states, in place of the second sentence of #col("COL-27") (nonzero codes precede `n` and are valid dates) and the slot addition of #col("COL-28"). Under CA1 the issuer attests that the identity, kind and value of each cell it signs agree, that each hashed term matches its preimage and that its subject and quantity keys are those of #col("COL-49").

#table(columns: (22%,1fr),
  table.header([Item],[Rule]),
  [Scoped identities, S=1],[After computing the messages of #rref("EXACT-24"), add 64·d (#rref("EXACT-28")) to every IRI identity that a table or the issuer graph opens, to IRI parameters and to computed IRIs. Add (j+1)·d to a blank identity in slot j, counted from zero, and 65·d to a blank that a CONSTRUCT template mints. Literals and credential graph names keep their identities. The k-th row of a group input, counted from one, takes the first grouping key −k·d if it is not live.],
  [Scoped identities, S>1],[Each identity x with family F and value V that a table, the issuer graph, a parameter or an operation yields becomes `x+F·d+V·d²+s·d³`. The scope s is j+1 for a blank in slot j, 65 for a minted blank, 66 for a credential graph name (F=2, V=0) and 0 otherwise. A row that is not live takes (128+k)·d³ in place of −k·d.],
  [Copies, S>1],[A triple copies one of an earlier slot only if the reference words, name view entries and #col("COL-49") subject and quantity keys opened for both rows also agree. The relation adds them in this order as coefficients of d⁴, d⁵, … to the object identity.],
  [Release words],[Use unscoped identities.],
  [Signed objects],[Refuse an unscoped object identity in 0…S in a live row.],
  [Date column],[Require each code to equal, modulo r, an integer c with `cutoff−2²⁷<c≤cutoff+2²⁷`, and compare c with the cutoff. For a true answer require a valid #col("COL-27") date for one nonzero code at or before the cutoff, and for a false answer that no nonzero code is at or before the cutoff. Where the subject date is opened (#rref("EXACT-24")), also require it to be a valid date.],
  [Values],[Check numeric value ranges only if the program reads values or the page holds quantities.],
)

== Canonical result and EncodeResult <sec-exact-result>

#rid("EXACT-36") Both parties MUST apply #msec("sec-canonical-result") to a single result matching Q. Under #mreq("VCQ-ANS-4") this method orders the rows of a query with ORDER BY by its keys and then by the encounter order of #rref("EXACT-46"). Keys compare in public order where both parties sort R themselves (#rref("EXACT-46")) or a public tail has the ORDER BY (#rref("EXACT-52")), and otherwise by the rank classes and offsets of #rref("EXACT-34"). For CONSTRUCT round-trip canonical default-graph N-Quads under #cite("RDF-CANON").

The #dfn[public order] takes the rank classes of #rref("EXACT-34") in their order, then a last class of all other and all ill-formed literals. Valid literals of every XSD numeric type compare by exact value, NaN first. `xsd:dateTime` and `xsd:dateTimeStamp` compare by exact instant, and `xsd:date` by that of its midnight, with a missing timezone read as `Z` and placed first on a tie. IRIs and simple strings compare by code points. Tagged strings and the last class compare by the code points of their lexical forms alone. Booleans compare false first. A date or time belongs to the last class if its number of seconds from 1970-01-01T00:00:00, in local time or in UTC, leaves the integer range (#rref("EXACT-14")). DESC reverses the order of its key, including unbound, but not the encounter order.

+ For each SELECT blank permutation, stable-sort by the ORDER BY keys, if any, then by public row key and blank indices. For unordered results the public row key follows Answers’ canonical term order, unbound first. For ordered results it is empty or the projected object under #rref("EXACT-46"), which compares IRIs without angle brackets.
+ Choose the lexicographically least compact JSON. For ordered results V only checks first use and #rref("EXACT-38").

#rid("EXACT-37") EncodeResult MUST return canonical bytes, the ASK boolean or nonemptiness bit and release words for QR, entry and canonical R. For a query with a public tail the release words are those of its core result (#rref("EXACT-52")).

#table(columns: (27%,1fr),
  table.header([Form],[Release words]),
  [Specialized ASK],[None],
  [Algebra prefix (complete for ASK)],[(identity,family,value) per parameter],
  [`TEXTMAP1` constants],[For strings, big-endian integers of successive 31-byte chunks of s. STRENDS takes the view 11 words of s from the first that contains a byte of s. LANGMATCHES takes lowercase s then uppercase s. A `*` range and case and cast views have none. For single characters, their codes (lowercase then uppercase for flag `i`). For SUBSTR, `min(n,128)+1`.],
  [SELECT, CONSTRUCT],[Append total count and J records with zero padding. Each record contains a marker then W projected identities or subject,predicate,object (W=3), or the released cell of #rref("EXACT-48"). Encode absence as zero and blank i as i+1. A release is #dfn[plain] without the product (`NUMERIC4`), `IRIPATH2` and `TEXTMAP1` rows of #rref("EXACT-48"). In a plain release with S>1, each released identity takes the three words (identity, F, V) of #col("COL-9") for its term, blank i takes (i+1,2,0) and absence three zeros. A blank in a column that cannot hold one (#rref("EXACT-14")) is an encoding failure. The label capacity sums, over blank-capable columns v, the lesser of J and δ(root,v). For queries that read neither credential data nor GRAPH it is 5 and every column counts as blank-capable.],
  [Unordered marker],[1 per row. Programs with the `IRIPATH2` BASE resolver or `NUMERIC4` products use the multiplicity per maximal equal run (one per triple).],
  [Ordered marker],[2 per strict public row-key descent, 1 otherwise per occurrence],
  [Kind bits],[In a plain release with S=1, add `2^(c+2)` to the marker for each zero-based column c whose released word is the identity of an IRI.],
)

The #dfn[distinct bound] δ(N,v) is 0 if node N does not bind v, and otherwise the lesser of N's bound (#rref("EXACT-12")) and the value below. A child #dfn[guarantees] v if v is guaranteed bound there (#rref("EXACT-13")). For CONSTRUCT the columns are subject, predicate and object, each with δ equal to the CONSTRUCT node's bound.

#table(columns: (37%,1fr),
  table.header([Node N],[Value]),
  [MINUS, semi-join],[δ of the left child],
  [Join],[The lesser δ of the children if both guarantee v, otherwise the sum],
  [OPTIONAL],[δ of the left child if it guarantees v, otherwise the sum],
  [UNION],[The sum of the children's δ],
  [BIND of v],[δ(child,w) if the expression is a variable w, otherwise N's bound],
  [FILTER, BIND of another variable, Project, ORDER BY, DISTINCT, REDUCED, Slice, hiding of another variable, Group with key v],[δ of the child],
  [Other],[N's bound],
)

#rid("EXACT-38") The relation MUST match the answer bit to existence and any released total to the number of live evaluation rows. Map used labels privately and injectively to nonzero blank identities. A record matches a live row only if its words agree with the row's cells and, where #rref("EXACT-37") adds kind bits, its kind bit for column c is set exactly when cell c is an IRI. Records with multiplicities count the matching rows. All other records in use precede the padding and correspond one to one to the live rows. In an ordered release the ranks of these rows MUST NOT decrease from record to record and MUST increase at marker 2.

== Exclusions and fixed choices <sec-exact-refusals>

#rid("EXACT-39") Implementations MUST preserve earlier Answers failures and ordinary SPARQL errors. Only procedure cases apply (#mreq("VCQ-ANS-6")).

#table(columns: (27%,1fr),
  table.header([Stage],[Failures and exclusions]),
  [Create 8 (values)],[Exclude value uses of floats, doubles, integer derivatives, invalid or unsupported XSD forms, zoned dates and durations, except as #rref("EXACT-32") and #rref("EXACT-48") define them. Exclude reads outside COL Table 7.],
  [Create 8 (results)],[Exclude data outside the data conditions, overflow, inexact rescaling, failed reconstruction, more than J rows, excess blanks and incompatible order or results.],
)

== Encode the statement <sec-exact-statement>

#rid("EXACT-40") Both parties MUST reconstruct x from stored QR, entry, resolved policy and AP (Answers Table 6). Ctx is the SHA of the concatenated bytes in table order, with multibase fields decoded.

#table(columns: (25%,1fr),
  table.header([Encoding],[Fields in order]),
  [Prefix],[`EXACTX02`],
  [Separate frames],[Method IRI, suite, profile, descriptor `hidden/freshProof/SHA256/{kind}/exact/[]` (replace `{kind}` with the uppercase query form), domain, original Q including whitespace, canonical result bytes],
  [Fixed],[`challenge‖u64(from)‖u64(until)` #linebreak() `‖u32(maxPresentationBytes)‖u32(maxResultSize)` #linebreak() `‖verificationKey`],
  [Bytes],[`S,ρ,hasList,hasAgreedK,hasStatus,hasHolder` (ρ counts resolved rows)],
  [If agreed],[QR's k],
  [If pinned],[`frame(listURL)‖rawDigest`],
  [If `dataConditions`],[`EXACTDC1‖u8(count)`, then a frame for each name],
  [Scope],[Frame IRIs without a count. `{}` sets hasHolder without frames.],
  [If `pseudonym`],[`EXACTNY1‖frame(label)‖u8(uses)`],
  [If `signedStatus`],[`EXACTSX1`, then a frame with the value of `signedStatus` as compact JSON with the members of each object in ascending order],
)

#rid("EXACT-41") Both parties MUST compute `authᵢ=P(f,I_hi,I_lo,K_x,K_y,sel)` with `f=EXACTAU2·2⁷²+schemaWord·2⁸+2·class+scope` in resolved row order. Pad to 16 with zeros.

#table(columns: (23%,1fr),
  table.header([Field],[Source]),
  [`I_hi,I_lo`],[#col("COL-15") identity halves],
  [`K_x,K_y`],[Issuer key coordinates],
  [Issuer #dfn[class]],[Issuer IRI's first one-based row position],
  [`schemaWord`],[The entry's schema word as an integer (#col("COL-2"))],
  [Scope],[Binding membership bit],
  [`sel`],[Issuer IRI identity for algebra, for specialization a bit that is 1 if the scan scope (#rref("EXACT-10")) is nonempty and any issuer restriction matches],
)

#rid("EXACT-42") Both parties MUST derive the #dfn[binding word] `b=P(words)` and the Groth16 inputs `x₁…x_ℓ`.

#table(columns: (12%,1fr),
  table.header([Order],[Words]),
  [1],[`EXACTST2,split(Ctx),split(h),ρ,auth₀,…,auth₁₅`],
  [2],[`split(type),timeCode(validityTime),` #linebreak() `timeCode(earliestCreated),minCredentials,cutoff,issuerOnly` #linebreak() Use the #col("COL-15") type digest for T and the #col("COL-13") time code, zero if absent. Algebra sets `cutoff=10101` and `issuerOnly=0`.],
  [3],[With `statusPolicy`, append `allowMissingStatus` and 16 ordered (snapshot,present) pairs padded with (0,0). A listed zero digest keeps `present=1`. With `signedStatus`, append the status words (#rref("EXACT-54")) instead.],
  [4],[With `pseudonym`, append `split(scope),uses,n` (#rref("EXACT-55")).],
  [5],[Release words, answer bit, K.y and `bit(K.x>−K.x)`],
)

The inputs are these words in order. Omit each word whose condition fails.

#table(columns: (12%,1fr),
  table.header([Order],[Inputs]),
  [1],[b],
  [2],[`P(EXACTHL1,h_hi,h_lo)` with `holderBinding`, `split(scope),uses,n` with `pseudonym`],
  [3],[`timeCode(validityTime),timeCode(earliestCreated),minCredentials`],
  [4],[For a specialized ASK, `cutoff` and then `issuerOnly`, which the Credential subject age case omits],
  [5],[With `statusPolicy`, `allowMissingStatus` and the 16 snapshot digests, zero padded. With `signedStatus`, the status words.],
  [6],[`auth₀,…,auth₁₅`],
  [7],[For the linkable method, one m per slot through S, zero padded (#col("COL-47"))],
  [8],[Release words, answer bit, K.x, K.y],
)

A list of more than 256 words keeps its first 255 words as inputs and ends with `x₂₅₆=P(EXACTPI2,words)` over the remaining words.

== Prove <sec-exact-prove>

#rid("EXACT-43") H MUST run Prove on x,w with separate Answers Create 11 approval.

+ Check that shape approval, policy, openings, signatures, snapshots, agreement and evaluation match x.
+ Use the matrices of #rref("EXACT-18"), a satisfying assignment and fresh independent uniform field randomizers.
+ Verify AP and recheck the window before release.

== Method Verify <sec-exact-verify>

#rid("EXACT-44") After Answers Verify 1–12, V MUST check x and decoded proof against its established VK.

+ Repeat admission, compilation, pin, agreement, codec and result checks and recompute `x₁…x_ℓ`.
+ Require that IC holds ℓ+1 points. Succeed exactly when `e(π_A,π_B)=e(α₁,β₂)·e(IC[0]+Σᵢxᵢ·IC[i],γ₂)·e(π_C,δ₂)`.

Only then run Answers Accept (#mreq("VCQ-ALG-13")) and accept only in the session that sent the request.

== Errors <sec-exact-errors>

#rid("EXACT-45") Services MUST report the first failure under Answers Table 8 and #mreq("VCQ-ALG-14"). A failed EncodeResult raises `PROOF_CREATION_ERROR` in Create and `METHOD_PROOF_ERROR` in Verify 13.

= Security considerations <sec-exact-security>

This section is non-normative.

The method makes no claim under #mreq("VCQ-STM-1"), #mreq("VCQ-STM-2") or #mreq("VCQ-STM-4"). All steps of the argument are *Assumed* (#mreq("VCQ-MTH-6")). #cite("ZKSPARQL-SECURITY"), section “Exact proof method”, gives the conditions of each property for classical and quantum adversaries.

Soundness needs honest setup and destroyed secrets (#rref("EXACT-18")). CA1, the honest and complete issuer projection, is also needed for S1, where duplicate checks compare graph digests, and for S4, where status is checked (#col("COL-37"), #col("COL-38")). CA1 also covers the statements of #rref("EXACT-50"), and the scoped identities assume that P on the messages of d is a random oracle. Binding the statement words to the proof assumes weak simulation extractability of Groth16.

= Privacy considerations <sec-exact-privacy>

This section is non-normative.

Any recurring observation makes the configuration *linkable*, as does a pseudonym with the same key, scope and use number. Otherwise presentations are unlinkable given one fixed entry and mode and a fresh k.

#cite("ZKSPARQL-SECURITY"), section “Exact proof method”, classifies every observation (#mreq("VCQ-MTH-11")) and lists what witness privacy excludes.

= Appendix A. Test vectors <sec-exact-vectors>

This section is non-normative.

The values follow from this text. Use COL A.2, listed issuer `urn:authority:1` and verification method `urn:key:1`. Omit checks, lists and agreement.

#table(columns: (32%,1fr),
  table.header([Input],[Test value]),
  [Bounds],[`S=minCredentials=maxResultSize=1`, `maxPresentationBytes=4096`],
  [Domain, window],[`https://shop.example`, `from=1`, `until=90`],
  [Synthetic h, VK pin, challenge],[32 repetitions of hexadecimal 08, 09, 04 respectively],
  [Commitment scalar],[s=1],
  [`columnSchema`],[`[76,73,67,69,78,67,69,51]` (`LICENCE3`)],
  [Q],[As below, without a final newline],
)

#text(size: 8pt)[
```
ASK { ?s <https://schema.org/birthDate> ?d FILTER(?d <= "2009-05-23"^^<http://www.w3.org/2001/XMLSchema#date>) }
```
]

Expect result bytes `{"boolean":true,"head":{}}`, cutoff 20090523, issuerOnly 0, header `01000000000000` and no release words. Field values are big-endian. B₀–B₂ and k are wire bytes. M, R and sₕ form a holder vector for a=1 in SIG-2 byte order.

List SHA covers `[[suite,"urn:authority:1","urn:key:1",K]]` with the COL Appendix A Multikey K (204 bytes). Snapshot uses `https://example.org/list`, both purposes, l=3 and hexadecimal byte 80.

#block[
#set text(size: 8pt)
#table(columns: (23%,1fr),
  table.header([Value],[Expected hexadecimal encoding]),
  [B₀ (j=1)],[`d1edfe2c35eb9b2a69aa31d41d25f6cc3e77ff989f5e9e2b59d544606ce56392`],
  [B₁ (j=36)],[`53be71c51a7ebd61fc510a18a82feda96f3a855d1f4e570343c84b31307feb0d`],
  [B₂ (j=17)],[`69212bcfb0f426553afdc08297100aa172cbbbb2df2bfb5dbeeba023b01e8a96`],
  [f],[`f7c60a0c77ffe34238f23cd0d1ddd4ab47a507600b6bcd9288ddbf1a35419864`],
  [m (COL A.2)],[`06d141f6ccd9e3039b14ac30b831a6d3486b184fca31ce187f67e5bc6c537b8a`],
  [auth₀ (#rref("EXACT-41"))],[`1afe5d5826ec009de63e6b77d6b1c1820708f70d182987475ba647b40128ac0e`],
  [d],[`164f8c7b4da402398a783896870f9ceddcf2e3336b865a11d7f95c95bdd50a80`],
  [k],[`7c7c5d0fc4aa6ef4990b635ccfb124bc6425a1dfe4c405d9dcdb53c9197d0084`],
  [K.x],[`1a26499b4782fdb1e38fcaea5fe670a73f98acdcd5ced088a6e5ea980631651a`],
  [Ctx],[`b45d2d9ee196804d02aea95df5c663fd04b416d2cafb9fd75d5a0e97ac5cdf8a`],
  [b],[`1ec0035acb2bc487d991e7a89d112d1d718beaff3e4ac76911a0e99763e4de72`],
  [Wide b],[`0696a1e9b9fa5494aa07d0cc9e44f588f3fc6ed562b305c5b2259de9391d66b5`],
  [Wide x₂₅₆],[`099edeef133ca62e4fc397a6d5438f8e3da81807f72b103afdf5ba621c030e21`],
  [M],[`05ff2fdda53cbcec8f23702ea8ca0e732aa0cdf701b7852974d79df61c7293f9`],
  [R],[`e10d8e7186fbc51389602200f235ede871b43897b50071ef1b2f19b1e3828a14`],
  [sₕ],[`fde778edea354cd172937c0926465b41377d74100611e65c79d7aa9673b88600`],
  [List SHA],[`3df2d9eea526cd2d3428f806e15efb3f2e9f651905d9573da20570c6c86a789c`],
  [Snapshot],[`0792c256b1ed0721ae34d9ab678ad39e99a86750485eca030b5da7cbc139472f`],
  [Matrix digest (ℓ+1=26, v=12840, N=16384)],[`d4b4e11e730fd1b5932ce7a8687ec40f812c309796e296155716197bc5cc2ac5`],
)
]

The 25 inputs are b, 0, 0, 1, 20090523, 0, auth₀, 15 zeros, 1, K.x and K.y. With status for the snapshot above and `holderBinding: {}`, auth₀ has scope 1 and the 43 inputs add `P(EXACTHL1,h_hi,h_lo)=M` after b and, after issuerOnly, `allowMissingStatus=0`, the snapshot and 15 zeros.

#text(size: 8pt)[
```
auth₀  064e2cc979bbf54eb76e46fc85d0f0761644110f6d856ac63723e13a3bc16b4e
Ctx    fe45e854f91ad89b8e4351be4ea38882166fe6013a319e1d746c1ca497fe8a77
b      20bcd341dbb3f0fabd087ff44fe35909c9dd228a3094304ffb0979e4db64add8
```
]

With `pseudonym` {`label`: `vote-2027-03`, `uses`: 2} the header is `01020000000000`. These are `scope` and n for (a,j), then Ctx and b for a=j=1. The 29 inputs add `split(scope),2,n` after b.

#text(size: 8pt)[
```
scope    d243f6a5e8b6906b4800103f32c367dcf62f87807b15445185b7eae8ac64b6a0
n (1,0)  16c0c1972a18a40c9030fee7aa1d77ec125730292bb18ab58d6316832e1b3f68
n (1,1)  2875bf3302ffb030102f68d689d48760bca7c436e866bbae807f6c83cce41081
n (7,1)  2ede99029e33e488518c663fbbcef3d313059fd73d5b2c8432a137a3b087a379
Ctx      2114dd1a6c64d6e371533248b322392267d71c28fdb794884f965a653482a2c7
b        2e2e74c50004af5c60b74728f74ff75c831babb4a280fb07dc349c1b0425ee18
```
]

Two signed lists use `https://example.org/list`, l=131,072, only the first bit set, `asOf=1`, `expires=91` and the issuer key of COL Appendix A. Of their seven `roots` nodes, those at positions 1 to 5 equal `fill₅`. `signedStatus` has `maxAgeSeconds=89`. With the revocation list alone (header `01008000000000`) there are 114 inputs, whose first five status words are given here, and with both lists (header `01008100000000`) 41.

#text(size: 8pt)[
```
roots[0]    2873f3de90d2b864ddee2899304a069e23786d13b5c0eb560d55ba51d533e6d0
fill₅       041427ef9d920eea17d39cd01efa15f87b5d86bc43d2681fa6e37498625106ab
roots[6]    2e9a54a196c7a3b3345b1a35b3d5af33a38ef82c69114232fe427e2da90fd8d2

revocation
digest      1b60a95154978eaec85e7c90fe6c1fa4a037979d05eaae1c29838c7a8e659182
message     1f1b009e4f82cd31bfa347d505f8cafa0d6e14e2af3efee3aa5025d79eafb5d6
signature   eff87d24ba3c1b83c149605ae8c7b5c2dd44072940965f568e77057a77a27895
            a142197650ab94ec7571b1e7b295f855c27935c36a6c440fb31cd21aa6a72503
words 1–5   0x070101
            1486d3d77a8e674111d183bc1444c47d631acb82a0cb154cce931213687efee6
            2aa3d1b1d50e5e851a21fa1cf846aa1db0ad969bb6f811401b540bfee54065bd
            0c276668fd2ac1411b8ccbcbb9e34dec5ec70281c4a2be63c7b63be5f2a1a0f2
            135916f1f8a97ff4a5afd50c1681751bbbcb0a548ac24692b2ba62f6a4627af4
Ctx         723ab75dd691b90e590dc27def4e453717f0e917a53a57b5d61b8ece496bd9b3
b           275b093c9a2a11a3a94bbfe60b1f3358d31bff10adcb120fe1d5bb3348d369d4

suspension
digest      08fda51a678fdcaf8f3d84eb4dcb578e1e3bdb6a4666bf85c33ec757064651b4
message     272d4ffc7da3f21902e2024bf5b5fe5b4654f1d4a4884aca20c11f7143446fae
signature   3f8568cae4c76b29cc98ce3ffa7dd3001074c83e0fccc03c38c9623dbe84d406
            1c9011a2704da7201f0320925b98db9c681c1b9db9f6890bacf05db6910ade04

both
Ctx         f8a7b7fc759dc9d5160057b3fc32aeb5cf9aa5a71dd8da20210edccfade424e8
b           261bdd153e905878f28b422dd5d55eed9ac4262d0e7e22abee94c490d6bcd0aa
```
]

For `SELECT ?x WHERE { VALUES ?x { 1 1 UNDEF } }`, `maxResultSize=3` and `Iₙ=2²³⁶+2¹²⁶+nU` expect the release words `[I₁,3,U,I₁,3,U,3,1,0,1,I₁,1,I₁]`. For `SELECT ?x WHERE { VALUES ?x { <urn:a> 1 } }` and `maxResultSize=2` they are `[id(urn:a),1,0,I₁,3,U,2,5,id(urn:a),1,I₁]`, where `id(t)` is the #col("COL-9") identity of t and `id(urn:a)=000275726e3a61` followed by 25 zero bytes. With S=2, `VALUES ?x { <urn:a> 1 UNDEF }` and `maxResultSize=3` give `[id(urn:a),1,0,I₁,3,U,3,1,0,0,0,1,id(urn:a),1,0,1,I₁,3,U]`. With the inputs above the following query has the parameters `schema:name` and `5`, J=1, result 1, release words `[id(schema:name),1,0,I₅,3,5U,1,1,I₁]`, 32 inputs and the listed values.

#text(size: 8pt)[
```
SELECT ?r { { SELECT (COUNT(*) AS ?c) { { SELECT ?n { ?s <https://schema.org/name> ?n } ORDER BY CONCAT(?n, "a") } } } BIND(IF(true, COALESCE(?c, 5, 6), 7) AS ?r) }

id(schema:name)  000268747470733a2f2f736368656d612e6f72672f6e616d6500000000000000
auth₀            2adba40e49ea7559cda5ecdd7ac713432ea84af543a29c24e30738d0d3e3ede0
Ctx              a603fa8b1c59bfa1b6c91dd53086a76c16e5d489f26f6574cac96ba2518acaad
b                07fd2970188117e1886b8e5f12886b02c4d4a99ae829c8e054cae9481385ef3d
```
]

The next two queries need data conditions. Both use `maxResultSize=8`, `maxPresentationBytes=16384` and an answer without rows, whose release words after the parameters are zero. The first has the schema word `LICWIDE3`, `dataConditions` `["short-text"]`, header `01100400380001` and 29 inputs. The second has `LICENCE3`, `["no-blank-key"]`, `01040000360008` and 43 inputs.

#text(size: 8pt)[
```
ASK { ?s <https://schema.org/name> ?v FILTER(?v < 'm') }

auth₀  028d7c6e1ccfe25cd71f6c00650b808598170619aa073570a6cc2e4f7c096b53
Ctx    98fb7ccee86308cd690844c01a12cee4ded1127b7d4ed7fe1bc93b45934d1f11
b      18d474aaa25a97fab8c0863292d5dc5b4bf9bec0cd8b084ecc399b3ba2acc77f

SELECT ?s { ?s <urn:payments:account> ?v } ORDER BY ?s

auth₀  2adba40e49ea7559cda5ecdd7ac713432ea84af543a29c24e30738d0d3e3ede0
Ctx    4cb8abd77499a792857728427b9f711931c6f18a36c6d022483214aa70d90637
b      13705a716f117a912687efd0d428e9e5f6a5f73b47e4840270f05145206be954
```
]

The wide rows of the table use `SELECT ?x WHERE { VALUES ?x { 1 … 1 } }` with fifty values 1 separated by single spaces, `maxResultSize=50` and `maxPresentationBytes=16384`. Its 274 words give 256 inputs, the last over eight pairs (1,I₁), then 1, K.x and K.y.

= Appendix B. Compatibility <sec-exact-compatibility>

This section is non-normative.

#table(columns: (1.4fr,1fr,1.3fr,.6fr),
  table.header([Identifier],[Profile],[Policy],[Mode]),
  [`schnorr-poseidon2-columns-v3`],[`vcq:Columns`],[Listed keys or pinned list],[Hidden],
)

The method supports no other row of #msec("sec-profile-registry") (#mreq("VCQ-MTH-8")). The #link("../zksparql-implementation-report/#impl-exact-status")[implementation report] covers `sparq-zk-exact` #cite("ENGINE").

#col("COL-42")–#col("COL-47") specify the PROVISIONAL linkable method #iri("urn:sparq:vcq:method:exact-g16-linkable:compact:v3") in revealed mode. H refuses it without the consent of #col("COL-45").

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
  [#rref("EXACT-9")–#rref("EXACT-16"), #rref("EXACT-53")],[@sec-exact-compile],[Both],
  [#rref("EXACT-46")–#rref("EXACT-48")],[@sec-exact-order],[Both],
  [#rref("EXACT-49")],[@sec-exact-closed],[Both],
  [#rref("EXACT-52")],[@sec-exact-tail],[Both],
  [#rref("EXACT-17")],[@sec-exact-proof],[Both],
  [#rref("EXACT-18")–#rref("EXACT-20")],[@sec-exact-key],[Both],
  [#rref("EXACT-21"), #rref("EXACT-22")],[@sec-exact-dataset],[H],
  [#rref("EXACT-23"), #rref("EXACT-24")],[@sec-exact-dataset],[Both],
  [#rref("EXACT-25")–#rref("EXACT-27"), #rref("EXACT-54"), #rref("EXACT-55")],[@sec-exact-checks],[Both],
  [#rref("EXACT-28")],[@sec-exact-commit],[H],
  [#rref("EXACT-29")–#rref("EXACT-35"), #rref("EXACT-50")],[@sec-exact-relation],[Both],
  [#rref("EXACT-36")–#rref("EXACT-38")],[@sec-exact-result],[Both],
  [#rref("EXACT-39")],[@sec-exact-refusals],[Both],
  [#rref("EXACT-40")–#rref("EXACT-42")],[@sec-exact-statement],[Both],
  [#rref("EXACT-43")],[@sec-exact-prove],[H],
  [#rref("EXACT-44")],[@sec-exact-verify],[V],
  [#rref("EXACT-45")],[@sec-exact-errors],[Both],
)

EXACT-51 remains reserved after retirement.

= Appendix D. Revision history <sec-exact-revisions>

This section is non-normative.

The initial draft dates from 16 December 2026. On 24 December 2026 #iri("urn:sparq:vcq:method:exact-g16:v2") with profile `algebra-bn254-v13` replaced #iri("urn:sparq:vcq:method:exact-g16:v1"), which is reserved and defined by this document at commit `3814be124c271c41cb33ac539ebf4fdb53679ad3`. It added public inputs, the fold, packed authorization digests, release records per row, #rref("EXACT-50") and Appendix E. On 28 December 2026 it took SPARQL 1.2 EBV, kind bits, the scope of minted blanks, zero codes for a false Date case, a snapshot digest of one permutation, the fold of the tail, three release words per cell and identities over family and value with S>1, direct comparison with a selected row, the identity of compared strings and the range of sort keys (#rref("EXACT-34")), the limit on nested Slice, MIN and MAX nodes (#rref("EXACT-9")) and shared coefficients in #rref("EXACT-19"). On 29 December 2026 profile `algebra-bn254-v14` replaced it. It bounds J by `maxResultSize`, charges a release for the words it moves (#rref("EXACT-12")), covers tagged strings in the identity rule of #rref("EXACT-34") and adds #rref("EXACT-52") and Appendix F. It then added the optional parameters `signedStatus` (#rref("EXACT-54")), `pseudonym` (#rref("EXACT-55")) and `dataConditions` (#rref("EXACT-53")). Profile `algebra-bn254-v15` then replaced `algebra-bn254-v14` and took the comparisons of Answers Definition 2 (#rref("EXACT-32")). Profile `algebra-bn254-v16` replaced it and added the condition `few-rows` (#rref("EXACT-53")).

= Appendix E. Status snapshots <sec-exact-snapshot>

This appendix is normative.

#table(columns: (22%,1fr),
  table.header([Snapshot],[Construction]),
  [Bits],[1≤l≤2²⁰, leftmost first, zero low padding. Positions from l read as 1.],
  [Nonzero mask],[Revocation (1), suspension (2), both (3)],
  [Leaves],[Leaf w is `Σᵢ bit(81w+i)·2ⁱ` over `i<81`, for ⌈l/81⌉ leaves. `fill₀=2⁸¹−1`.],
  [Tree],[Nine times, pad the level to a multiple of three with `fillₖ` and replace each triple by `P(x,y,z)` without a label. Set `fillₖ₊₁=P(fillₖ,fillₖ,fillₖ)`.],
  [Digest],[The digest is the first word of `pi(root,u_hi,u_lo,EXACTSH3·2⁸+mask)` (#enc("ENC-9")), with u the URL digest of #col("COL-13"). It omits l, so lists that agree once positions from l read as 1 share a digest.],
  [Path],[Write the index in 13 base-3 digits, lowest first. Four select the bit within its leaf, nine the child positions from the leaves up.],
)

= Appendix F. Work of a public tail <sec-exact-widths>

This appendix is normative. It counts the work of a tail in #rref("EXACT-52").

A tail is charged for max(J,1) rows. Each row costs 3 units, plus the cost of every core column that the tail reads and of every subexpression, including each occurrence of a variable or constant and every branch. Nothing is dropped under #rref("EXACT-13"). A BIND and a key cost only their expressions. A value with lexical width l and annotation width a costs `max(1,l+max(a−64,0))`. Both widths count as term sizes for the limit of 16,384 bytes.

The table gives l, a and the number s of fraction digits. An entry "operand" copies the same quantity of the first operand, and an empty entry is 0. Widths are in bytes.

The string width of a column is the greatest number of bytes in the text or the tag of a simple or tagged string that it can hold, and its IRI width that of an IRI. Each is 0 if the column can hold no such term. Otherwise they are the widths of #rref("EXACT-14"), or 128 and 256 where it gives none. Graph names and results of DATATYPE have the IRI width 256. In the core, LANG has the string width 12 if its operand can hold a tagged string and otherwise 0, TZ has 6, and SUBSTR, STRBEFORE, STRAFTER, REPLACE, UCASE, LCASE and STRLANG keep the string width of their first operand. A typed literal here is neither a simple nor a tagged string.

#table(columns: (30%,1fr,22%,17%),
  table.header([Value],[l],[a],[s]),
  [Core column],[The greatest of its string width, its IRI width, 128 if it can hold a typed literal and the width of each typed literal of Q in it, which adds the datatype IRI outside families 3, 4 and 10],[256 if it can hold a literal of family 9, otherwise 64, or its string width if greater and it can hold a tagged string],[The most digits it can have (#rref("EXACT-14"))],
  [IRI in Q],[Bytes of the absolute IRI],[],[],
  [Literal in Q],[Bytes of its lexical form],[Bytes of its tag or datatype IRI],[Its digits for `xsd:decimal`],
  [Comparisons, sameTerm, IN, AND, OR, NOT, BOUND, STRLEN, functions other than casts with a boolean result],[5],[],[],
  [`+`, `−`],[max(384,s+3)],[],[Greatest of the operands],
  [`×`],[max(384,s+3)],[],[Sum of the operands],
  [`÷`],[384],[],[18],
  [Signs, ABS],[max(384,s+3,operand)],[operand],[operand],
  [SECONDS],[max(384,s+3)],[],[l of the operand],
  [Cast to `xsd:decimal`],[s+3],[],[max(384,l of the operand)],
  [CEIL, FLOOR, ROUND, YEAR, MONTH, DAY, HOURS, MINUTES, TZ, TIMEZONE, other casts],[max(384,operand)],[operand],[operand],
  [IF, COALESCE],[Greatest of the possible results],[As l],[As l],
  [STR, STRBEFORE, STRAFTER, SUBSTR],[operand],[operand],[operand],
  [LANG, DATATYPE],[max(64,a of the operand)],[],[],
  [STRLANG],[operand],[l of the second operand],[],
  [STRDT],[operand],[l of the second operand],[l of the operand],
  [CONCAT],[Sum of the operands],[Greatest of the operands],[],
  [UCASE, LCASE],[The operand, times 6 unless it is ASCII],[operand],[operand],
  [ENCODE_FOR_URI],[3 times the operand],[operand],[operand],
  [REPLACE],[The operand times max(1,l of the replacement)],[operand],[operand],
  [IRI],[operand, plus the bytes of BASE, plus 1],[],[],
  [SHA256, SHA384, SHA512],[64, 96, 128],[],[],
)

The tail reads every core column whose variable occurs in one of its expressions, also in BOUND. BOUND costs 5 units and nothing more for the occurrence of its variable. A variable that a BIND of the tail defines has the widths, s and the ASCII property of its expression. Count `a != b` as NOT of `a = b`, `a NOT IN (…)` as NOT of `a IN (…)`, and a sign after an operand as the binary operator. A value counts as ASCII if it is one of these.

- A literal of Q in ASCII
- A core column that can hold neither an IRI nor a string outside ASCII
- A result of IF, COALESCE or CONCAT whose possible results or operands all count as ASCII
- A result of STR, STRBEFORE, STRAFTER, SUBSTR, STRLANG, STRDT, UCASE, LCASE, ENCODE_FOR_URI or REPLACE whose first operand counts as ASCII, for REPLACE also its replacement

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
  ("TAOCP3", [D. E. Knuth. The Art of Computer Programming, Volume 3: Sorting and Searching. Second edition. Addison-Wesley, 1998.]),
  ("FIPS180-4", [NIST. FIPS 180-4, Secure Hash Standard.]),
  ("RDF-CANON", [W3C. RDF Dataset Canonicalization 1.0, Appendix A.]),
  ("SPARQL12-QUERY", [W3C. SPARQL 1.2 Query Language.]),
))

== Informative references <sec-exact-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. `zksparql-security`.]),
  ("ENGINE", [The sparq project. `sparq-zk-exact` and `sparq-merkle-suite`, revision `1affdd309b0e1baaea96950674db22978c134197`.]),
))
