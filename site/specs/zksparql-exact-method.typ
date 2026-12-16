// Exact proof method (provisional): Groth16 proofs of SPARQL answers over columnar credentials.


#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Exact Proof Method for SPARQL Query Answers")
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

// A reference to a requirement of the columnar credential specification.
#let col(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-columnar-credentials/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a section of the circuit method, by its label.
#let csec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zksparql-circuit-method/#" + name))[#raw(name)]
  } else [#cite("ZKSPARQL-CIRCUIT") #raw("<" + name + ">")]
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

// A reference to a requirement of the Merkle cryptosuite specification, by its identifier.
#let mrk(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// A reference to a requirement of the term-encodings specification, by its identifier.
#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}

// An identifier in code type that may break after a colon in the paged output; the HTML
// output keeps it whole.
#let iri(s) = context {
  if target() == "html" { raw(s) } else { s.split(":").map(raw).join([#raw(":")#sym.zws]) }
}

#spec-head() <sec-exact-title>

#intro-section("abstract", "Abstract")[
  In hidden mode, one Groth16 proof covers the requested checks and exact ASK, SELECT or CONSTRUCT answer over selected whole columnar credentials.
] <sec-exact-abstract>

#sotd() <sec-exact-status>

The externally unaudited research prototype (`e0f7e5a8c`) claims no v1 wire compatibility. Never alias these values.

#table(columns: (26%,1fr,22%),
  table.header([Profile],[Suite],[Schema word]),
  [Target v1],[`schnorr-poseidon2-columns-v1`],[`LICENCE1`],
  [Engine v2],[`schnorr-poseidon2-columns-v2`],[`LICENCE2`],
)

The statement, public input derivation and holder key check are STABLE. This specification, capacity profile, bounds, widths, refusals and tie-breaking remain PROVISIONAL. Neither label establishes v1 compatibility or security assurance.

= Introduction <sec-exact-intro>

Notation follows #cite("ZKSPARQL-ANSWERS") (Main), #msec("sec-terminology") and Definitions 1–3 and 6. COL, ENC and SIG denote #cite("ZK-COLUMNAR-CREDENTIALS"), #cite("ZK-TERM-ENCODINGS") and #cite("ZK-SIGNATURE-ALGORITHMS").

The first `|C|` of S credential positions (#dfn[slots]) are #dfn[live]. COL defines #dfn[pages] (Table 3 column groups), #dfn[families] (#col("COL-9") value classes) and #dfn[openings] (private inputs reproducing signed credentials).

== Conformance <sec-exact-conformance>

#rid("EXACT-1") Capitalized keywords follow BCP 14 (#cite("RFC2119"), #cite("RFC8174")). Imperatives inherit their identifier's MUST. Conformance claims MUST specify the method IRI, parameters, policy, mode, checks, query forms and proof representation. Each operation (Main Table 7, #msec("sec-operations")) takes QR and the entry first.

#table(columns: (20%,1fr),
  table.header([Role],[Required operations]),
  [Both],[Supports, EstablishKey, ResultKind, DecodeTrustList, statement and result encoding],
  [Holder H],[Order, GraphName, Commit, Prove and the opening],
  [Verifier V],[Method Verify],
)

H's proofs MUST pass method Verify for the same x. V MUST match its decision for identical x, bytes and key environment.

= Data model <sec-exact-data>

== Method declaration <sec-exact-declaration>

#rid("EXACT-2") For #iri("urn:sparq:vcq:method:exact-g16:v1"), ResultKind MUST return `exact` for `vcq:hidden` over whole `vcq:Columns` credentials and fail otherwise. Require the default `freshProof`. Reject selectable `inProofHash`. Derive is inapplicable. The descriptor fixes `SHA256` although field hashes use Poseidon2. Anyone with x, the noninteractive BN254 proof #cite("GROTH16") and the approved verifying key (VK) can verify without a transcript or attestation. Verification changes require another configuration or identifier.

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
  [`profile`],[`algebra-64-bn254-v5`],
  [`schema`],[T is #iri("https://licensing.example/vocab#DrivingLicence"), distinct from `LICENCE1`.],
  [`allowedTypes`],[`[T]`],
  [`maxCredentials`],[Integer S (1–4)],
  [`minCredentials`],[Integer minimum (0–S) under #rref("EXACT-9")],
)

== Limits and encodings <sec-exact-limits>

#rid("EXACT-4") Implementations MUST apply Main validation, byte encoding, Digest (h), canonicalization and local pins for #iri("https://w3id.org/sparq/vcq/v1") and #iri("https://www.w3.org/ns/credentials/v2"). Check sizes first. Fetch no contexts or lists during processing. Additional credential contexts and parser limits remain PROVISIONAL (#col("COL-20")).

#table(columns: (27%,1fr),
  table.header([Notation],[Encoding]),
  [`u8,u16,u32,u64`],[Unsigned big-endian integers],
  [Strings],[UTF-8],
  [Concatenation ‖],[`frame(t)=u64(byteLength(t))‖t`],
  [SHA],[SHA-256 #cite("SHA256")],
  [P],[#enc("ENC-9") over BN254's scalar field of order r],
  [#dfn[word]],[One field element in 32 big-endian bytes],
  [`split`],[Split digests into high-first 16-byte integers. Never reduce to one word.],
  [Boolean word or byte],[0 or 1],
  [G,L],[Baby Jubjub generator and order under SIG],
)

Where a construction names a label, its SHA input begins with the label's eight ASCII bytes and P takes their big-endian integer; the commitment prefix of #rref("EXACT-28") and unlabelled hashes such as `SHA(suite)` keep their own inputs. ENC #link("../zk-term-encodings/#tab-domains")[Table 4] registers every label (#enc("ENC-11")). Keep `EXACTSN2` distinct from the issuer nonce label `EXACTSN1`.

#table(columns: (28%,1fr),
  table.header([Input],[Limits]),
  [QR],[65,536 bytes overall, 16,384 for Q, nonempty domain, fresh unpredictable nonzero 32-byte challenge],
  [Inclusive window],[UTC whole seconds (`Z`), Unix times `0≤from<until≤253402300799`],
  [Dataset],[256 credential triples before merging, their named copies and S issuer triples],
  [`maxResultSize`],[Positive u32 counting ASK once, SELECT occurrences or distinct CONSTRUCT triples],
  [Separate execution and encoding caps],[16 variables per schema and result, 256 released rows or triples, five released blanks],
  [Canonicalization (QR, credential, CONSTRUCT)],[262,144/65,536/131,072 bytes each way, 256/64/256 quads respectively, 4,000 Hash N-Degree Quads calls and 20,000 permutation steps each],
  [`maxPresentationBytes`],[Preflight this positive u32 cap with a zero commitment, dummy proof, any list and an empty SELECT (actual header) or false ASK otherwise. Recheck AP against both caps (request and 131,072 bytes).],
)

== Issuer policy and check inputs <sec-exact-policy>

#rid("EXACT-5") Implementations MUST preserve 1–16 `IssuerKeys` or `TrustListReference` rows without sorting or deduplication. Wider ordering remains PROVISIONAL.

#table(columns: (26%,1fr),
  table.header([Field],[Requirement]),
  [Mechanism],[`securingMechanism:["Columns"]`, target suite and schema word],
  [Absolute IRIs],[Repeatable issuer, unique verification method],
  [Key],[One canonical nonidentity prime-order SIG-6 Multikey per requirement, controller equal to issuer, repeats allowed],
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

#rid("EXACT-8") Supports MUST accept only jointly supported entries, modes, policies, limits, checks and compiled queries. Before wallet access H MUST confirm local support, obtain and validate the artifact (#rref("EXACT-19")), match the authenticated peer origin to the domain and obtain consent to an ordered selection covering either answer. Integration with Main history and Create 11 and 14 remains PROVISIONAL.

== Compile the query <sec-exact-compile>

#rid("EXACT-9") Implementations MUST compile Q with S and `maxResultSize` under Main Definition 2 and SPARQL 1.2 simple entailment #cite("SPARQL12"). The engine uses `sparq-spargebra` 0.4.6.

+ Allow only ASK, CONSTRUCT and SELECT without dataset clauses. Removing Slice, Distinct and Reduced MUST expose SELECT's Project. Try #rref("EXACT-10") first, then the listed algebra preserving path sequences. Reject SERVICE, triple terms and unlisted forms.
+ Require a positive minimum throughout aliases and subplans for OPTIONAL, MINUS, grouping (including implicit aggregation), slicing, negation or value expressions visiting EXISTS, IF (even folded), AND or OR. Positive EXISTS tests alone permit zero.
+ Reject variable-predicate scans (including negated property sets) anywhere alongside `< <= > >=`, ORDER BY, MIN or MAX.
+ Before setup, evaluate programs lacking both GRAPH and page reads on empty input. Refuse unrepresentable results.

#rid("EXACT-10") Specialized ASK MUST match after removing an optional Project then an optional top Filter.

#table(columns: (18%,1fr),
  table.header([Case],[Rule]),
  [Scope],[Peel GRAPH wrappers around GRAPH. Reject shared outer graph variables. The innermost GRAPH sets the #dfn[view] (search domain) unless a peeled IRI other than `vcq:verifiedIssuers` forces an empty view.],
  [Issuer],[Use `GRAPH vcq:verifiedIssuers { ?g vcq:verifiedIssuer O }`. O is the required issuer IRI or a variable distinct from g. Alone, this pattern needs no filter, allows a graph variable distinct from g,O and uses cutoff 10101. Set issuerOnly exactly for this case unless forced empty.],
  [Date],[Match `?s <https://schema.org/birthDate> ?d` with distinct variables and exactly one outer or inner `?d <= literal` filter. Convert the timezone-free #col("COL-12") date to cutoff YYYYMMDD.],
  [Date view],[Use the default graph, an empty view for GRAPH IRIs or named graphs for distinct `?g`. Only `GRAPH ?g` may join the fixed issuer pattern on g in either order. Keep O distinct from s,d.],
  [Eligibility],[Nonempty view and any required issuer match],
  [Answer],[Return true exactly when some eligible live slot satisfies `issuerOnly OR 0<date≤cutoff`. The engine scans dates even for issuerOnly. For v1 open page 0 (#col("COL-36")) or remove that read (PROVISIONAL).],
)

#note[Any qualifying birth date in the credential graph suffices, even with holder binding. Binding it to the credential subject requires an explicit join in the general algebra reading page 0 (#col("COL-36")).]

#rid("EXACT-11") Compilers MUST derive the tree locally. Record operands, ordered input/output schemas, bounds, multiplicity, graph, projection and ascending scope and page sets. Distinct and Slice inherit projection, which defaults to schema order. Number variables from zero on first encounter with separate pattern blanks and fresh synthetic variables. Index #col("COL-9") parameters separately from zero per constant occurrence. Reject unencodable terms and duplicate headers or projections.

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
  [Project],[Record the variable list before the child. Clear correlation and reject outer mentions throughout.],
  [Filter],[Child, test],
  [Extend],[Child, target (new to child and outer scope), expression],
  [Order],[Child, keys],
  [Group],[Child, grouping variables, each aggregate output then its operand],
  [Construct],[Child, template in component order with separate blank indices],
)

Visit expressions left to right, adding child schemas to outer scope. For EXISTS or NOT EXISTS filtering two joined scans, visit the basic graph pattern's in-scope variables first. If none is right-only, push the filter left and charge both joins.

Union reads including nested tests. Use the predicate page in COL Table 3 or page 0 otherwise. Fixed GRAPH scans read only the issuer relation.

#rid("EXACT-12") Compilation MUST reject excess using saturating nonnegative integer arithmetic. Charge each node its bound plus extras.

#table(columns: (28%,1fr),
  table.header([Quantity],[Limit or notation]),
  [Nodes],[96 including rewrites],
  [Rows],[8,192 potential occurrences per node],
  [Parameters],[256],
  [Work],[100,000 units],
  [a,b],[Child bounds],
  [w,c],[Output width, page capacity],
  [n],[Expression bound (normally a)],
)

#table(columns: (34%,26%,1fr),
  table.header([Operator],[Bound],[Extra work]),
  [Scan (default, variable GRAPH, fixed GRAPH)],[cS, c, S],[0],
  [Basic graph pattern],[≥S],[0],
  [VALUES],[Row count],[0],
  [Join, OPTIONAL, UNION, MINUS],[ab, ab+a, a+b, a],[MINUS adds ab. OPTIONAL tests use n=ab.],
  [Unary operators],[a],[Order adds 16a² per key, DISTINCT ⌊a²·max(w,1)/2⌋ and Slice a²(1+w).],
  [GRAPH (fixed, variable)],[a, (S+1)a],[Scale child work likewise.],
  [Group],[b=1 without keys, otherwise b=a],[Add ab plus ab per aggregate (32ab for extrema), a² per DISTINCT and ab(128+8a) extra per GROUP_CONCAT.],
  [Construct (t≤32 triples)],[at≤256],[Add 4a²t over Slice and apply DISTINCT.],
  [Release (root bound a)],[ASK (J=0), otherwise `J=min(maxResultSize,a)≤256` (#rref("EXACT-4"))],[aJ·max(w,1)],
  [Expression, test, IN item, ordered comparison, binary arithmetic],[n],[max(n,1), n, n, 40n, 24n],
  [EXISTS],[n],[Multiply nested work by max(n,1).],
)

#rid("EXACT-13") Compilers MUST restrict expressions to these forms. Fold literal boolean IF and decisive left AND/OR tests. Skipped branches allocate no parameters.

#table(columns: (24%,1fr),
  table.header([Form],[Operands and operators]),
  [Terms],[Variables, IRIs, literals, tests as values],
  [Tests],[Effective boolean value (EBV), BOUND(variable), sameTerm, comparisons, IN (≤32 alternatives), logic, EXISTS],
  [Conditional],[IF, nonempty COALESCE],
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
  [Special],[1],[Fold IRI and SHA256/384/512 on simple literals. Require absolute IRIs and lowercase hexadecimal hashes.],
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

With DISTINCT/REDUCED allow only projected order variables and, below the outermost query, parameters.

#rid("EXACT-14") Admission MUST union types and maximize widths through VALUES, branches, joins, aliases and correlated scopes without filter narrowing. A v1 signature cannot establish engine issuance guarantees. Authenticate them or refuse dependent plans. Alignment with #col("COL-9"), #col("COL-29") and #col("COL-39") remains PROVISIONAL.

#table(columns: (20%,34%,1fr),
  table.header([Page],[Predicate and capacity],[Engine assumptions]),
  [0],[All (64)],[`https://schema.org/name` takes simple strings ≤12 bytes.],
  [1–4],[`urn:payments:` account (8), amount (8), returned (8), category (16)],[IRIs ≤30 bytes, object text ≤12 bytes, no families 8,9,11,14, no blank endpoints on pages 2–4],
)

At U=10¹⁸ cap (scaled magnitude, written scale) at (2¹⁰⁹−1,18), using 2⁹⁶−1 at issuance. Apply #col("COL-9") independently.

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
  [AVG],[(a,18) after checking (na,i)],
)

#table(columns: (24%,1fr),
  table.header([Domain],[Rule]),
  [Text],[Require short inputs and outputs (≤12 UTF-8 bytes each for text and tag, no opaque values). Case changes require ASCII. STR excludes typed inputs and takes max(text,IRI). URI encoding triples lengths. Casts exclude strings and opaque values.],
  [CONCAT],[Sum lengths.],
  [GROUP_CONCAT],[Exclude typed and IRI inputs. Require separator≤12 and `n·text+max(n−1,0)·separator≤12` bytes.],
  [Order],[Require short text and exclude durations. Sorting and extrema require IRIs ≤30 bytes. MIN, MAX and SAMPLE forbid possible blanks.],
  [Slice],[Nonempty partial cuts forbid possible projected blanks unless the Slice itself is the root and keeps one row. Test template variables for CONSTRUCT.],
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

Reject nullable children of `+` and nullable repetitions with outer endpoints. Each closure requires edge bound e≤8 for 16 vertices, has bound 256 and adds 320e+4096 work. Zero length requires page 0 outside fixed GRAPH and adds 2c+1 rows and 2c² work, where c=64 inside GRAPH and 64S otherwise.

#rid("EXACT-16") Key reuse MUST preserve shape. Recheck admission for every request.

#table(columns: (24%,1fr),
  table.header([Shape test],[Fields]),
  [Required],[S, hidden mode, holder/status/SELECT presence, ordering, output indices, J, parameter count],
  [Plan],[Shared specialized shape or full indexed tree including pages, UNDEF positions, directions, separators and cuts],
  [Ignored],[Names, spelling, parameter values, minimum-selection flag],
)

== Proof representation <sec-exact-proof>

#rid("EXACT-17") Implementations MUST use checked arkworks 0.6.0 compression. Verify ranges, curve, subgroup, complete consumption and identical re-encoding. Subscripts identify groups.

#table(columns: (28%,1fr),
  table.header([Object],[Encoding]),
  [BN254 point],[Little-endian x (32 bytes per component, c0 first)],
  [Last byte, bits 7,6],[`y>−y` (compare c1 first), infinity (zero x and sign)],
  [Vector prefix],[Little-endian 64-bit element count],
  [`proof.proofValue` (#mreq("VCQ-DOC-8"))],[Nonidentity A₁,B₂,C₁ (32+64+32=128 bytes)],
  [Unprepared VK],[α₁,β₂,γ₂,δ₂, vector IC (two G1 points for 1,u). Require nonzero γ₂ and `IC[1]`. Prepare pairings locally.],
)

== Setup and EstablishKey <sec-exact-key>

#rid("EXACT-18") Setup MUST compile local rank-one constraints using `LibsnarkReduction` on v variables (1,u,private assignments). Append two rows selecting 1,u in A alone. Zero-pad and interpolate A,B,C columns over the arkworks general domain of size N for constraints+2. Sample independent cryptographic secrets α,β,γ,δ,τ with τ outside that domain. At τ compute aᵢ,bᵢ,cᵢ, `Z=τ^N−1` and `tᵢ=βaᵢ+αbᵢ+cᵢ`. Destroy secrets. Portable matrix ordering remains PROVISIONAL.

#table(columns: (28%,1fr),
  table.header([Artifact order],[Encoding with `[x]ⱼ` denoting generator multiplication]),
  [Header],[`u8(S)‖u8(holderPresent)‖u8(statusPresent)` #linebreak() `‖u16(queryBytes)‖u16(limit)‖query`. Use template source and limit max(1,J) for algebra, zero length and limit for specialization.],
  [Proving key],[VK (`ICᵢ=[tᵢ/γ]₁` for i=0,1), β₁,δ₁],
  [Query vectors],[`A₁=[aᵢ]₁,B₁=[bᵢ]₁,B₂=[bᵢ]₂` (length v each), `H₁=[τ^j·Z/δ]₁` (j=0…N−2), `L₁=[tᵢ/δ]₁` (i=2…v−1)],
  [Auxiliary],[Vector `Pᵢ=[τ^i]₁` (i=0…N), `D=[τ]₂,E=[τ^N]₂`],
)

#rid("EXACT-19") Importers MUST cap artifacts at 128 MiB before hashing, round-trip all bytes, check lengths and recompile nonempty templates as algebra at header bounds. Each batch uses fresh independent uniform 128-bit little-endian coefficients z on both sides. Angle brackets denote linear combination.

#table(columns: (22%,1fr),
  table.header([Check],[Required identities for generators g,q and pairing e]),
  [Powers],[`P₀=g,P₁≠0,P_N≠g`],
  [Nonzero],[`α₁,β₁,β₂,γ₂,δ₁,δ₂,D,E,IC[1]`],
  [Exponents],[Match β,δ,P₁,P_N by pairing against opposite generators.],
  [Recurrence],[`e(〈z,P[1…N]〉,q)=e(〈z,P[0…N−1]〉,D)`],
  [Matrices],[Multiply local matrix m by z. Append z₀,z₁ for A only. Zero-pad to N, inverse transform and combine with `P[0…N−1]` for Fₘ. Check `〈z,A₁〉=F_A` and `〈z,B₁〉=F_B` separately.],
  [Groups],[`e(〈z,B₁〉,q)=e(g,〈z,B₂〉)`],
  [Quotients],[Zero z outside private indices for (Y,d)=(L₁,δ₂) and public indices for (IC,γ₂). Require `e(〈z,Y〉,d)=e(〈z,A₁〉,β₂)·e(α₁,〈z,B₂〉)·e(F_C,q)`.],
  [H],[`e(〈z,H₁〉,δ₂)=e(〈z,P[0…N−2]〉,E−q)`],
)

#rid("EXACT-20") EstablishKey MUST match compiled shapes and VK digests. V MUST use its checked setup or register against an independent whole-artifact SHA pin from trusted setup records. Holder approval never authorizes verifier keys. H MUST cache only by whole-artifact SHA and recheck the VK pin. Distribution, registry protocol and persistent setup identifiers remain PROVISIONAL.

== Order, GraphName and the issuance link <sec-exact-dataset>

#rid("EXACT-21") H MUST apply Main Obtain (#msec("sec-profile-columns"), #col("COL-22")) with whole coverage and an authorized key. Rebuild all projections from canonical N-Quads and signed proof instants before verifying. Keep the immutable opening, method, key, salt, message m and signature private. Equivalence to byte validation remains PROVISIONAL.

#rid("EXACT-22") Order MUST preserve selection and agreement order in C. Require `minCredentials≤n=|C|≤S` and authorize every live slot. Reject duplicate (issuer IRI, canonical graph SHA) pairs across all keys and salts.

#rid("EXACT-23") GraphName MUST return blank `g{f}_{i}`. Using methodIRI remains PROVISIONAL.

#table(columns: (23%,1fr),
  table.header([Component],[Value]),
  [f],[Lowercase hexadecimal `SHA(EXACTGN1‖h‖frame(methodIRI))`],
  [i],[Zero-based decimal slot index],
  [Graph identity],[i+1],
  [Source blanks],[`b{f}_{i}_{old}` where old is the canonical label without `_:`],
  [Default graph],[First occurrences of scoped triples (#col("COL-28") after hashing)],
  [GRAPH variable],[Credential graphs in slot order then `vcq:verifiedIssuers` even when empty],
  [Sole GRAPH IRI],[Only `vcq:verifiedIssuers` contains `(gᵢ,vcq:verifiedIssuer,issuer)` per slot. Nested GRAPH resets the view.],
)

#rid("EXACT-24") For each live slot the relation MUST open one enabled #rref("EXACT-41") row, recompute #col("COL-16") m (`EXACTMS4`) and verify #col("COL-17") (`EXACTSC1`). Detect duplicates by issuer class (#rref("EXACT-41")) and both graph digest halves. Issuer and holder signatures are noninterchangeable. Require nonidentity subgroup keys and nonce points, canonical responses below L and integer challenge reduction `P=e+qL<r`, `0≤e<L`, `0≤q≤7`.

#table(columns: (23%,1fr),
  table.header([Opening],[Authentication under #col("COL-35")–#col("COL-38")]),
  [Specialized],[Authenticate 64 date positions (`EXACTBD1`, #col("COL-27")). Require a live prefix of 1–64 rows, valid dates only within it and zeros elsewhere. Retain signed roots.],
  [Algebra],[Open the count (1–64) and complete planned pages (`EXACTTB2`) including zero tails. Nonzero subject identities form a prefix matching the count on page 0. Keep unread roots and date digest opaque.],
  [Padding],[Zero inactive slots through S except required empty hashes, generator keys and identity nonces.],
)

== Credential checks <sec-exact-checks>

#rid("EXACT-25") For each live slot the relation MUST compare #col("COL-13") time codes (zero means absent). At t=`validityTime` require `validFrom≤t` (substitute `created` if absent), `validUntil≥t` and `expires>t` where those ends exist. Independently require `created≥earliestCreated` when requested.

#rid("EXACT-26") H MUST supply one private Schnorr signature per distinct holder key A=aG at its first covered occurrence. Require a unique usable Multikey per covered slot.

#table(columns: (27%,1fr),
  table.header([SIG-1 step],[Value]),
  [Message],[`M=P(EXACTHL1,split(h))`],
  [Nonce],[`z=P(EXACTHN1,a,M)`, `kₙ=z mod L`],
  [Retry on zero],[Use `kₙ=P(EXACTHN1,z,M) mod L` with unreduced z. A second zero precludes signing. The failure interface remains PROVISIONAL.],
  [Challenge],[`R=kₙG`, `e=P(EXACTHC1,R.x,R.y,A.x,A.y,M) mod L`],
  [Response],[`sₕ=(kₙ+ea) mod L`],
  [Relation],[`sₕG=R+eA`],
)

#rid("EXACT-27") V MUST validate status lists including minimum length and recency. H MUST supply validated snapshots. Both MUST refuse `statusPolicy` as unsupported unless the opening includes page 0 and every `status:statusSize` object has identity 2¹¹⁰+10¹⁸ (#col("COL-37")). The engine omits this test. Revised status shape and setup remain PROVISIONAL.

With status enabled the relation MUST authenticate the complete prefix of 0–4 entries and zero padding (#col("COL-14")). Only `allowMissingStatus` permits none. Prove every index is in range and holds zero in an accepted snapshot matching URL and purpose.

#table(columns: (22%,1fr),
  table.header([Snapshot],[Construction]),
  [Bits],[1≤l≤2²⁰, leftmost first, zero low padding, depth d=bitLength(l−1)],
  [Nonzero mask b],[Revocation (1), suspension (2), both (3)],
  [Leaves],[`P(EXACTSL1,bit)`, `empty₀=P(EXACTSP1)`],
  [Parents],[`node(x,y)=P(EXACTSN2,x,y)`, `emptyⱼ₊₁=node(emptyⱼ,emptyⱼ)`],
  [Root],[At layer j append `emptyⱼ` for odd counts above one. Hash ordered pairs until one remains.],
  [Path],[Read index bits lowest first, zero indicating left. Zero-fill unused siblings through 32.],
  [Digest (#col("COL-13"))],[`P(EXACTSH1,urlHigh,urlLow,b,l,d,root)`],
)

== Commit <sec-exact-commit>

#rid("EXACT-28") Commit MUST bind only the n ordered messages under the resolved policy. Store a fresh uniform scalar `0≤s<L` in 32 canonical big-endian bytes. For an agreed k reuse the saved order and opening and require identical bytes.

+ For i=0,1,2 try u32 j from zero. Set `y=SHA("sparq/exact-g16/commit/v1"‖u8(i)‖u32(j))`. Skip y≥r or missing roots. Choose the smaller x, multiply the point by eight and retain the first valid nonidentity subgroup point Bᵢ.
+ Split `d=P(EXACTDS1,EXACTMS4,n,m₀,…,mₙ₋₁)` (no messages for empty C). Compute `K=sB₀+d_high·B₁+d_low·B₂`.
+ Encode k as K.y in 32 little-endian bytes with high bit `[K.x>−K.x]`. Require subgroup membership and exact round trip, allowing identity.

== The proof relation <sec-exact-relation>

#rid("EXACT-29") One witness MUST satisfy #msec("sec-statement") S1–S4 for the same C,D, checks, commitment, Q, complete R and reconstructed public input. Each potential row carries a live bit and partial mapping with three zeros per unbound cell. Only live rows contribute.

#note[OPTIONAL, MINUS, NOT EXISTS, aggregates and negation cover only presented credentials. Absence there says nothing about other wallet entries, other issuances or external data. A positive minimum cannot establish completeness.]

#rid("EXACT-30") Evaluation MUST produce these occurrences (Main Definition 2).

#table(columns: (23%,1fr),
  table.header([Operation],[Live occurrences]),
  [Scan],[All scoped identity matches, one empty mapping for an empty pattern],
  [VALUES],[Listed rows without UNDEF bindings],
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

#rid("EXACT-31") Repetition MUST emit each reachable pair once including cycles (`+`, `*`). Use direct edges for `?`. For zero length replace diagonals with the fixed endpoint even if absent, otherwise all distinct active subjects and objects. Apply both endpoint tests and refuse overflow.

#rid("EXACT-32") Expressions MUST preserve true, false and error (#col("COL-29"), #rref("EXACT-39")). Apply SPARQL masking. Term errors yield unbound. Equivalence between the engine's oxrdf 0.3.3 display spellings and canonical N-Quads remains PROVISIONAL where escaping matters.

#table(columns: (25%,1fr),
  table.header([Operation],[Engine result within admitted domains]),
  [IF],[Selected branch],
  [COALESCE],[First bound value],
  [IN],[Priority true, error, false],
  [BOUND],[Nonzero identity],
  [Type tests],[Require bound operands.],
  [EBV],[Nonzero numeric, boolean or simple string value],
  [Comparability],[Compare signed values across families 3,4,10 or within 5,6,7,12,13 or one packed language family.],
  [Equality],[Require bound operands. sameTerm compares identities. Value equality accepts identical terms or equal comparable values. Otherwise return false for comparable operands, either resource, two strings (7/8), either language string, date versus dateTime or two durations. Other pairs yield errors. Negate defined equality for inequality.],
  [Arithmetic],[Compute `a+b,a−b,ab/U` exactly. Round `aU/b` to nearest, ties away from zero. Nonnumbers and zero divisors give errors.],
  [Result family],[4 for division, priority 4,10,3 otherwise, unchanged for ABS],
  [ROUND, FLOOR, CEIL],[Preserve integers and return family 10 for decimals. ROUND ties toward positive infinity.],
  [Casting numbers or booleans],[Truncate toward zero for integers and test nonzero for booleans.],
  [Time components],[Local dateTime components as integers except SECONDS (family 10)],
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

#rid("EXACT-33") Grouping MUST emit one row per occupied key tuple or one global row even on empty input. Ignore unbound arguments. DISTINCT compares identities or whole mappings for `COUNT(*)`.

#table(columns: (26%,1fr,20%),
  table.header([Aggregate],[Result],[Empty input]),
  [COUNT],[Occurrence count],[Integer zero],
  [SUM, AVG],[Promote sums as addition. Divide by count for AVG using family 4 division. Nonnumeric inputs leave both unbound.],[Integer zero],
  [MIN, MAX],[Extrema by (order key, identity)],[Unbound],
  [SAMPLE],[Least identity],[Unbound],
  [GROUP_CONCAT],[Lexical forms in identity order with the specified separator or one space],[Empty string],
)

#rid("EXACT-34") Rank MUST count strictly preceding rows under lexicographic ASC/DESC keys. Compute `key=family·2²⁴¹+offset`.

#table(columns: (30%,38%,1fr),
  table.header([Order family],[Terms],[Offset]),
  [0, 1],[Unbound/error, blank],[0],
  [2],[IRI],[Reversible payload],
  [3,4,5,6,7,8],[Numeric, boolean, dateTime, date, simple string, tagged string],[2¹¹⁰+value plus one for zoned dateTime],
)

For each Slice use rank if ordered, then projected identities replacing blanks by their first one-based tuple positions, then occurrence index. Keep the clamped half-open OFFSET/LIMIT window.

#rid("EXACT-35") CONSTRUCT MUST reuse template blanks within solutions and allocate fresh ones across solutions. Skip triples with unbound or literal subjects, non-IRI predicates or unbound objects. Break ties in template order by success bits and variable identities, using zeros on failure. Slice solutions before taking the triple set.

== Canonical result and EncodeResult <sec-exact-result>

#rid("EXACT-36") Both parties MUST apply #msec("sec-canonical-result") to one result matching Q. Preserve spellings, lowercase language tags and specify non-string datatypes. Reconstruct computed terms by family and reject undecodable cells.

#table(columns: (22%,1fr),
  table.header([Form],[Canonical encoding]),
  [ASK],[`{"boolean":true,"head":{}}` or its false counterpart],
  [SELECT],[List `head.vars` in projection order (code-point order for star). Include only bound names in `results.bindings`.],
  [CONSTRUCT],[Round-trip canonical default-graph N-Quads under #cite("RDFC10") with SHA and c14n labels.],
)

+ For each SELECT blank permutation stable-sort by rank or zero, public row key and blank indices. Compare unbound before blanks, then IRIs before literals by spelling if unordered, otherwise nonblanks by identity.
+ Assign b0,b1,… on first use rowwise. Choose the lexicographically least compact JSON. V MUST repeat unordered minimization or check ordered first use and #rref("EXACT-38").

#rid("EXACT-37") EncodeResult MUST return canonical bytes, the ASK boolean or nonemptiness bit and release words for QR, entry and canonical R.

#table(columns: (27%,1fr),
  table.header([Form],[Release words]),
  [Specialized ASK],[None],
  [Algebra prefix (complete for ASK)],[(identity,family,value) per parameter occurrence],
  [SELECT, CONSTRUCT],[Append total count and J records with zero padding. Each record contains a marker then W projected identities or subject,predicate,object (W=3). Encode absence as zero and blank i as i+1.],
  [Unordered marker],[Multiplicity per maximal equal run (one per triple)],
  [Ordered marker],[2 per strict public row-key descent, 1 otherwise per occurrence],
)

#rid("EXACT-38") The relation MUST prove existence matches the answer bit and live count matches any released total. Map used labels privately and injectively to nonzero blank identities. Check unordered multiplicities. Prove a bijection to matching ordered positions with nondecreasing ranks increasing strictly at marker 2.

== Exclusions and fixed choices <sec-exact-refusals>

#rid("EXACT-39") Implementations MUST preserve earlier Main failures and distinguish SPARQL errors from #mreq("VCQ-ANS-6") exclusions. Classification and enforcement remain PROVISIONAL, including correlated expressions, permitted COL reads and unordered blank ties. Verify agreement with Main's implicit `Z` time zone, comparison errors, canonical order (language tags and term ties) and JCS #cite("JCS"). The engine round-trips compact UTF-8 JSON in code-point order, which can differ from UTF-16 order. H's comparison cannot extend what the relation proves. Treat residual equivalence as assumed under #mreq("VCQ-STM-2").

#table(columns: (27%,1fr),
  table.header([Stage],[Exclusions or failures]),
  [Admission],[Unsupported plans, bounds or checks],
  [Build/Order (Create 6 only)],[Credentials outside authenticated range guarantees],
  [Create 7],[Credential check failures],
  [Query (Create 8)],[Value use of floats, doubles, integer derivatives, invalid or unsupported XSD forms, zoned dates, fractional dateTimes or durations, mixed local/zoned comparisons, language EBV, value reads outside COL Table 7],
  [Procedure (Create 8)],[Overflow, inexact rescaling, failed reconstruction, excess blanks, incompatible order or result, empty CONSTRUCT, triple terms, directional literals],
  [Direct Prove],[Refuse excluded credentials or procedures. For query exclusions refuse if all evaluations are excluded or some yield R and all yielding R are excluded. Otherwise a different fixed result or unattainable R gives another failure.],
)

== Encode the statement <sec-exact-statement>

#rid("EXACT-40") Both parties MUST reconstruct x from stored QR, entry, resolved policy and AP (Main Table 6). Hash these concatenated decoded bytes with SHA for Ctx.

#table(columns: (25%,1fr),
  table.header([Encoding],[Fields in order]),
  [Prefix],[`EXACTX02`],
  [Separate frames],[Method IRI, suite, profile, `hidden/freshProof/SHA256/{kind}/exact/[]` (substitute uppercase form), domain, original Q including whitespace, canonical result bytes],
  [Fixed],[`challenge‖u64(from)‖u64(until)` #linebreak() `‖u32(maxPresentationBytes)‖u32(maxResultSize)` #linebreak() `‖verificationKey`],
  [Bytes],[`S,a,hasList,hasAgreedK,hasStatus,hasHolder` (a counts resolved rows)],
  [If agreed],[QR's k],
  [If pinned],[`frame(listURL)‖rawDigest`],
  [Scope],[Frame IRIs without a count. `{}` sets hasHolder without frames.],
)

#rid("EXACT-41") Both parties MUST compute `Aᵢ=P(EXACTAU1,Ih,Il,x,y,schemaWord,class,scope,q)` in row order. Pad to 16 with zeros.

#table(columns: (23%,1fr),
  table.header([Field],[Source]),
  [Ih,Il],[#col("COL-15") identity halves],
  [x,y],[Key coordinates],
  [Issuer #dfn[class]],[Issuer IRI's first one-based row position],
  [Scope],[Binding membership bit],
  [q],[Issuer IRI identity for algebra, eligibility for specialization],
)

#rid("EXACT-42") Both parties MUST derive the sole Groth16 input `u=P(words)`. Include 32 words plus 33 with status and any release words.

#table(columns: (12%,1fr),
  table.header([Order],[Words]),
  [1],[`EXACTST2,split(Ctx),split(h),a,A₀,…,A₁₅`],
  [2],[`split(EXACTTY1(T)),timeCode(validityTime),` #linebreak() `timeCode(earliestCreated),minCredentials,cutoff,issuerOnly` (#col("COL-15") type digest, 10101,0 for algebra)],
  [3],[Only with status, allowMissingStatus and 16 ordered (snapshot,present) pairs padded with (0,0)],
  [4],[Release words, answer bit, K.y and `bit(K.x>−K.x)`],
)

== Prove <sec-exact-prove>

#rid("EXACT-43") H MUST run Prove on x,w with separate Main Create 11 approval.

+ Check shape approval, policy, openings, signing evidence, snapshots and agreement. Match the full evaluation to x.
+ Use #rref("EXACT-18")'s matrices, a satisfying assignment and fresh independent uniform field randomizers.
+ Encode and self-verify before returning bytes. Recheck window and AP bounds before release.

#table(columns: (31%,1fr),
  table.header([Object],[Fields]),
  [AP],[`requestDigest`, k, hidden mode, R, any list, one `QueryAnswerProof`],
  [`QueryAnswerProof`],[Purpose `queryAnswer`, method, challenge, domain, proof bytes],
)

== Method Verify <sec-exact-verify>

#rid("EXACT-44") After Main Verify 1–12, V MUST check x and decoded proof against its established VK.

+ Repeat admission, compilation, pin, agreement, codec and result checks. Recompute release words and u.
+ Succeed exactly when `e(A,B)=e(α₁,β₂)·e(IC[0]+u·IC[1],γ₂)·e(C,δ₂)`.

Only then run Main Accept with a nondecreasing clock and durable atomic challenge consumption shared across instances and methods. Credit only the confirmed original session.

== Errors <sec-exact-errors>

#rid("EXACT-45") Services MUST report the first failure under Main Table 8 and #mreq("VCQ-ALG-14"). H MAY mask only Create 4–14 failures as consent refusal. Keep internal errors local. Mapping `Refused` remains PROVISIONAL.

#table(columns: (36%,1fr),
  table.header([Site],[Main error]),
  [Validate],[Main's malformed request, invalid query, unsupported issuer policy and resource limit errors],
  [Approval, expiry, method availability],[`CONSENT_REFUSED_ERROR`, `REQUEST_EXPIRED_ERROR`, `NO_ACCEPTABLE_PROOF_METHOD_ERROR`],
  [Supports (checks, other)],[`UNSUPPORTED_CREDENTIAL_CHECK_ERROR`, `PROOF_METHOD_NOT_ADMITTED_ERROR`],
  [EstablishKey, Policy],[`VERIFICATION_KEY_MISMATCH_ERROR`, `ISSUER_POLICY_ERROR`],
  [Build, checks, bounds],[`CREDENTIAL_NOT_ADMITTED_ERROR`, `CREDENTIAL_CHECK_FAILED_ERROR`, `BOUND_EXCEEDED_ERROR`],
  [Agreement, exclusion, other proving failure],[`INPUT_COMMITMENT_MISMATCH_ERROR`, `RESULT_NOT_PROVABLE_ERROR`, `PROOF_CREATION_ERROR`],
  [Canonicalization limits],[`RESOURCE_LIMIT_ERROR`],
  [Result form, size, mode],[`RESULT_FORM_ERROR`, `RESULT_SIZE_ERROR`, `SIGNATURE_MODE_ERROR`],
  [Verify 13, unavailable backend],[`METHOD_PROOF_ERROR`, `BACKEND_UNAVAILABLE_ERROR`],
  [Accept],[`VALIDITY_WINDOW_ERROR`, `CHALLENGE_REPLAY_ERROR`, `CHALLENGE_STORE_ERROR`],
)

= Security considerations <sec-exact-security>

This section is non-normative.

The *Assumed* bounds in #cite("ZKSPARQL-SECURITY") require trusted setup, secret destruction, extraction with extended artifacts, binding encodings, independent commitment bases, exhaustive honest #col("COL-38") projections (CA1), correct evaluation and checks, and atomic storage (STORE). Third parties trust the setup owner.

#table(columns: (23%,44%,1fr),
  table.header([Property],[Classical adversary],[Quantum adversary]),
  [S1–S4],[Conditional service soundness],[Trivial bound 1],
  [Binding],[Agreement binds ordered C. Statement binding across approved keys remains an independent PROVISIONAL assumption.],[No active guarantee],
  [Possession],[Extraction supports issuer and covered holder signature access. Freshness also assumes unforgeability and unpredictable challenges. Delegation remains possible.],[No active guarantee],
  [Replay],[One consumption per challenge under STORE],[STORE without assured request binding],
  [Completeness],[Proof success assumes matching compilation and setup (#mreq("VCQ-STM-2")). Service additionally requires approvals, availability, bounds, window and consumption.],[Same functional premises],
)

#mreq("VCQ-STM-1"), 2 and 4 remain unestablished for this build. Source tests alone establish no *Tested* or *Proved* v1 claim.

= Privacy considerations <sec-exact-privacy>

This section is non-normative.

Hiding openings, selected rows, holder keys and status paths assumes correct setup, independent fresh randomness and Groth16 zero knowledge. Hiding excludes answers, selection and approval choices, query history, refusal, timing, transport and remote prover access. Keep witnesses local or account for every recipient.

#table(columns: (29%,1fr),
  table.header([#mreq("VCQ-MTH-11")],[Observations outside R under either policy]),
  [Request-determined],[Contexts, types, purpose, method, domain, challenge, request digest, mode, reuse, proof length, QR's VK identifier],
  [Derived from fields and R],[Wrapper syntax and length],
  [List],[Only pinned lists expose bytes, keys, methods and length. These recur unless uniquely pinned.],
  [Fresh],[New commitments and proofs require joint independence and zero knowledge given successful encoding. Otherwise classify both as recurring.],
  [Recurring],[Agreed commitments and entry or mode choices can link presentations for either adversary. Passive quantum privacy requires statistical or perfect hiding and zero knowledge.],
)

= Appendix A. Test vectors <sec-exact-vectors>

This section is non-normative.

Use COL A.2 with listed issuer `urn:authority:1`, method `urn:key:1` and no checks or agreement.

#table(columns: (32%,1fr),
  table.header([v1 input],[Test value]),
  [Bounds],[`S=minCredentials=maxResultSize=1`, `maxPresentationBytes=4096`],
  [Session],[`https://shop.example`, 1–90],
  [h, VK pin, challenge],[32 repetitions of hexadecimal 08, 09, 04 respectively],
  [Commit],[s=1],
  [List (#rref("EXACT-6"))],[One row, 204 bytes],
  [Snapshot encoding only],[`https://example.org/list`, both purposes, l=3, hexadecimal byte 80, d=2],
)

Omit Q's final newline.

#text(size: 8pt)[
```
ASK { ?s <https://schema.org/birthDate> ?d FILTER(?d <= "2009-05-23"^^<http://www.w3.org/2001/XMLSchema#date>) }
```
]

Expect true, default view, cutoff 20090523, eligibility 1, issuerOnly 0, class 1, header `01000000000000` and no release words. Read fields big-endian, points and separate SIG-2 signature (a=1) in wire order.

#block[
#set text(size: 8pt)
#table(columns: (23%,1fr),
  table.header([Value],[Expected hexadecimal encoding]),
  [B₀ (j=1)],[`d1edfe2c35eb9b2a69aa31d41d25f6cc3e77ff989f5e9e2b59d544606ce56392`],
  [B₁ (j=36)],[`53be71c51a7ebd61fc510a18a82feda96f3a855d1f4e570343c84b31307feb0d`],
  [B₂ (j=17)],[`69212bcfb0f426553afdc08297100aa172cbbbb2df2bfb5dbeeba023b01e8a96`],
  [f],[`876b8cd85e6f39f31ccff8263fbba9d117ff085b2fc313519a8d096f620d8b42`],
  [A₀ (#rref("EXACT-41"))],[`23a8a92799d6cc638db6608f98af56297298e8f51157ab2dcf5fa96f5f124b07`],
  [d],[`059e776aec98990e10055cac9895ae3ab57732983ea7d33edab0efe82ece36bf`],
  [k],[`82c0727510db654abe19b27fe441ffb709ccf274a53754294aab4bf0023223ab`],
  [Ctx],[`a4893f45971cf1ab477b0ca02efde6e6d612b60e3dab56d642735c5e4d3ddf7e`],
  [u],[`05df7717ebb88e53a29ba8ac2ab0fb4950c383cf5dbab03ddb581863f36a51b7`],
  [M],[`05ff2fdda53cbcec8f23702ea8ca0e732aa0cdf701b7852974d79df61c7293f9`],
  [R],[`e10d8e7186fbc51389602200f235ede871b43897b50071ef1b2f19b1e3828a14`],
  [sₕ],[`fde778edea354cd172937c0926465b41377d74100611e65c79d7aa9673b88600`],
  [List SHA],[`34a59b69f744a78823698157ffc1ee05bc6aedabf584c6629ec07083faaab9d5`],
  [Snapshot],[`162ecbf6ada80187909ee3e843d71aa52370953af6da95d3a761f12aa806f87c`],
)
]

For `SELECT ?x WHERE { VALUES ?x { 1 1 UNDEF } }` with maxResultSize=3 and I=2¹¹⁰+U, expect `[I,3,U,I,3,U,3,1,0,2,I,0,0]` and bit 1. Reject a bound of two, duplicate credentials, 127-byte proofs and identity proof points.

Positive and negative proof fixtures covering every Main Table 7 operation remain PROVISIONAL.

= Appendix B. Compatibility and implementation status <sec-exact-compatibility>

This section is non-normative.

#table(columns: (36%,21%,1fr),
  table.header([Main Table 4 identifier],[Status],[Coverage or missing checks (#mreq("VCQ-MTH-8"))]),
  [`schnorr-poseidon2-columns-v2`],[Specified],[Listed keys or pinned list, hidden whole credentials, fresh or agreed k],
  [`eddsa-rdfc-2022`],[Unsupported],[Signature and canonical RDF projection],
  [`ecdsa-rdfc-2019`],[Unsupported],[ECDSA and canonical RDF projection],
  [`eddsa-jcs-2022`],[Unsupported],[Signature and authenticated JCS conversion to RDF],
  [`ecdsa-sd-2023`],[Unsupported],[Separate containment evidence],
  [`bbs-2023`],[Unsupported],[Derived proof and containment],
  [`application/vc+jwt`],[Unsupported],[JOSE envelope, algorithm and conversion],
  [`application/vc+cose`],[Unsupported],[COSE envelope, algorithm and conversion],
  [MerkleRoot family],[Unsupported],[Each signature, root and complete scan],
)

No parameter enables another profile. This revision lacks a verified v1 implementation or proof vector. Implementation, publication URL, context catalogue, setup files and operation vectors remain PROVISIONAL.

The v2 engine #cite("ENGINE") uses #iri("urn:sparq:vcq:issuance:columns:v1") with `Imported::import`, `Plan::bounded`, `Setup::generate_for`, `Approved::prove_many` and `VerifierKey::verify`.

`ed25519-columns-link-v2` and `mldsa44-columns-link-v2` belong to the separate PROVISIONAL method #iri("urn:sparq:vcq:method:exact-g16-linkable:v1"). The hidden method accepts neither. Every revealed presentation is *linkable by design*. Issuers and verifiers recognize each stable digest and signature across fresh proofs. Neither variant sends salts, openings or holder evidence.

#table(columns: (21%,1fr),
  table.header([Stage],[Revealed mode]),
  [Admission],[Require `LICENCE2`, one listed native key, no list and minimum=S. H refuses by default without `allow_linkable` and request-specific selection consent.],
  [Import],[`Imported::import_linkable` verifies the reconstructed projection. Each issuance uses a fresh secret 32-byte salt.],
  [Key coordinates],[`split(SHA(LINKKEY1‖frame(suite)‖frame(rawKey)))`],
  [Proof],[H appends `word(m)‖signature` per slot after 128 proof bytes. V checks strictly increasing digests and verifies strict Ed25519 (64 bytes) or pure ML-DSA-44 (2,420 bytes, empty context) over `SHA(suite)‖word(m)`. Only the ML-DSA-44 issuer signature is post-quantum.],
  [Context],[The initial context names this method, suite and `revealed` mode. Its halves give `SHA(LINKCTX1‖word(high)‖word(low)‖frame(pairs))`.],
  [Circuit],[All S slots are live. Recompute and commit to digests under `LINKMSG1`. Replace `EXACTST2` with `LINKSTM1` and insert digests before release words.],
)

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
  [#rref("EXACT-17")],[@sec-exact-proof],[Both],
  [#rref("EXACT-18")–#rref("EXACT-20")],[@sec-exact-key],[Both],
  [#rref("EXACT-21")–#rref("EXACT-24")],[@sec-exact-dataset],[H],
  [#rref("EXACT-25"), #rref("EXACT-26")],[@sec-exact-checks],[H],
  [#rref("EXACT-27")],[@sec-exact-checks],[Both],
  [#rref("EXACT-28")],[@sec-exact-commit],[H],
  [#rref("EXACT-29")–#rref("EXACT-35")],[@sec-exact-relation],[H],
  [#rref("EXACT-36"), #rref("EXACT-37")],[@sec-exact-result],[Both],
  [#rref("EXACT-38")],[@sec-exact-result],[H],
  [#rref("EXACT-39")],[@sec-exact-refusals],[Both],
  [#rref("EXACT-40")–#rref("EXACT-42")],[@sec-exact-statement],[Both],
  [#rref("EXACT-43")],[@sec-exact-prove],[H],
  [#rref("EXACT-44")],[@sec-exact-verify],[V],
  [#rref("EXACT-45")],[@sec-exact-errors],[Both],
)

= Appendix D. Revision history <sec-exact-revisions>

This section is non-normative.

The initial draft (16 December 2026, `e0f7e5a8c`) follows #csec("sec-circ-declaration").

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
  ("SHA256", [NIST. FIPS 180-4, Secure Hash Standard.]),
  ("RDFC10", [W3C. RDF Dataset Canonicalization 1.0, Appendix A.]),
  ("SPARQL12", [W3C. SPARQL 1.2 Query Language.]),
  ("JCS", [IETF. RFC 8785, JSON Canonicalization Scheme (JCS).]),
))

== Informative references <sec-exact-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. Informative. `zksparql-security`.]),
  ("ZKSPARQL-CIRCUIT", [The sparq project. `zksparql-circuit-method`.]),
  ("ENGINE", [The sparq project. `sparq-zk-exact` and `sparq-merkle-suite`, revision `e0f7e5a8c9914cde558c02554956f85308682d04`.]),
))
