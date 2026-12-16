// zkVM proof method for SPARQL query answers over verifiable credentials: the proof method
// risc0-authenticated-rdf:v5 of the main specification (zksparql-answers). One program, run
// inside a zero-knowledge virtual machine, authenticates the credentials, builds the dataset
// and evaluates the query; the verifier checks a receipt against the journal it expects.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "zkVM Proof Method for SPARQL Query Answers")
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

// A requirement and a section of the term-encodings specification, and a requirement and a
// section of the signature-algorithms specification, cited by identifier or stable label.
#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let esec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#" + name))[#raw(name)]
  } else [#raw("<" + name + ">")]
}
#let sig(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let ssec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#" + name))[#raw(name)]
  } else [#raw("<" + name + ">")]
}

// A citation that only the HTML form prints, next to a `msec` that prints it in PDF.
#let hcite(key) = context {
  if target() == "html" { cite(key) }
}

// A row number of the declaration table, with a stable anchor.
#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  The method `urn:sparq:vcq:method:risc0-authenticated-rdf:v5` #cite("ZKSPARQL-ANSWERS") proves exact SELECT, ASK and CONSTRUCT answers. A fixed program in a zero-knowledge virtual machine (zkVM) recomputes issuer messages from the holder's credentials, builds the dataset and evaluates the verifier's query. The verifier receives the result, credential commitment and proof. Revealed mode adds each signed message and issuer signature for service verification. The entry selects the receipt kind, method hash and credential suite (`eddsa-rdfc-2022`, `ecdsa-rdfc-2019` with P-256 or `eddsa-sha256-merkle-2026`).
]

#sotd()

This research prototype has had no external security audit. It targets sparq `93c687c` and RISC Zero zkVM 3.0.6 #cite("RISC0-ZKVM"). Tracked differences from this specification include guest behaviour, so no build of that revision qualifies for approval. The repository contains no proof object for its program. #cite("ZKSPARQL-IMPL") tracks tasks and the publication status of @sec-zkvm-vectors.

= Introduction <sec-zkvm-intro>

This section is non-normative.

Subject to @sec-zkvm-trust, the method supports RDF-signing issuers and queries with aggregates, paths, subqueries or ordering. A zkVM applies a proof system (a prover and a checker for statements) to program execution. The goal is to verify published output while keeping the remaining execution private. The program's input combines request values the verifier knows with the private credential data and a dataset salt.

== Terminology <sec-zkvm-terms>

The main specification #hcite("ZKSPARQL-ANSWERS") #msec("sec-terminology") supplies terms and `cred:`, `sec:`, `vcq:`, `rdf:` and `xsd:`.
`dcterms:` denotes `http://purl.org/dc/terms/` and `t:` denotes `urn:sparq:result-table:v3:`.
#cite("ZK-MERKLE-CRYPTOSUITE") (MRK) defines leaf, Merkle root and tree salt.
#cite("ZK-TERM-ENCODINGS") (ENC) defines comparison key and key profile.
#cite("RDF-CANON") defines canonical N-Quads and the canonicalization algorithm RDFC-1.0. The RDFC suites are suites 0 and 2 in Table~4. Suite 1 is the Merkle suite.

A #dfn[word] is an unsigned 32-bit integer. `u32le` encodes a word in four little-endian bytes. `u64le` encodes an unsigned 64-bit integer in eight little-endian bytes. Strings use UTF-8. ∥ concatenates bytes. `tag(s)` appends a zero byte to the ASCII string s. `frame(b)` is `u64le(byteLength(b)) ∥ b`. A #dfn[hash collision] occurs when one hash maps unequal inputs to the same digest. Collision resistance makes finding such a pair infeasible for the stated adversary.

A #dfn[guest program] (guest) is a program for the RISC Zero 3.0.6 zkVM processor. The #dfn[guest program file] is its compiled byte sequence in loadable form. Its artifact digest locates it among approved files. The zkVM computes an eight-word #dfn[image ID] from the file. The #dfn[guest input] is the sequence of words the guest reads. Its #dfn[journal] is the byte sequence it publishes. Both parties compute the #dfn[expected journal] J for comparison (#rref("ZKVM-23")).

A #dfn[claim] contains the image ID, the exit status and the SHA-256 digest of the journal. A #dfn[receipt] contains an inner receipt (a proof with the claim or its digest), the journal and unprotected metadata. The #dfn[public inputs] are the values checked against a proof. For receipts they are the verifier-supplied image ID and the journal. The receipt verifies when the proof establishes that this image exited normally with code 0 and published those bytes. Development mode substitutes a placeholder inner receipt.

A #dfn[succinct receipt] contains one execution proof obtained by recursively verifying proofs of parts. The control identifier names the final combining program. A #dfn[Groth16 receipt] proves succinct verification #cite("GROTH16") using pairings (maps from two groups to a third preserving scalar multiplication in either argument). Setup generates public parameters with temporary secrets. The receipt verifier holds parameters, accepted combining program identifiers and, for Groth16, the setup verification key. #dfn[Soundness] means accepted statements are true up to a stated error probability.

A #dfn[credential suite] is a row of Table~4. A #dfn[backend] is a row of Table~6. The #dfn[in-proof hash] H is the hash the method selects for its own digests. Its 32-byte output on a byte string is an #dfn[in-proof digest]. The entry suite, entry backend and entry H are the effective `parameters` values including defaults. Together they form the #dfn[configuration]. An #dfn[approved guest] is a guest program file accepted as implementing #rref("ZKVM-24"), with its artifact digest, image ID and sole H.

To obtain the RDF dataset called the #dfn[proof configuration], remove the proof value from the issuer proof, include the credential's `@context` and convert to RDF under the suite. The #dfn[configuration hash] c is SHA-256 of its canonical N-Quads #cite("FIPS180-4"). The #dfn[document hash] d determines credential order. The #dfn[identity value] e detects repeats. Both are 32 bytes long. A credential record holds the graph, proof configuration and proof bytes. The #dfn[authorization table] is the set of rows the guest accepts for one presentation. Each row gives an issuer IRI, verification method IRI and public key. The #dfn[row of a credential] matches the verification method in its proof configuration.

#dfn[Capacities] are guest maxima fixed across requests (Table~9). The #dfn[evaluation limits] are the eight request bounds in Table~8, grouped into dataset, result and work limits. A #dfn[limit failure] reports an exceeded Table~8 bound. The #dfn[dataset text] supplies the triples for evaluation (@sec-zkvm-dataset). The #dfn[guest request] is the request record read by the guest. It includes a 32-byte nonce derived from the request digest. #rref("ZKVM-15") and #rref("ZKVM-16") define the policy and guest request digests.

The #dfn[result member] encodes the journal answer. A SELECT tuple represents one solution with one optional string per variable. A #dfn[cell] is the string for a bound variable. The #dfn[result table] is an RDF graph that records which bindings share a blank node. For a fixed request and entry, canonical bytes (@sec-zkvm-statement) have #dfn[normal form] exactly when the #dfn[round trip] (EncodeResult, then DecodeResult) succeeds and returns identical bytes.

== Conformance <sec-zkvm-conformance>

The abstract, status, marked sections, examples and notes are informative. The introduction marker ends before @sec-zkvm-terms. All other text is normative, including Terminology, Conformance, @sec-zkvm-trust and @sec-zkvm-req-index. Only uppercase MUST carries BCP~14 force #cite("RFC2119") #cite("RFC8174"). Each requirement contains that keyword and begins with its bracketed identifier `ZKVM-<n>`.

A product conforms in a class if it meets every requirement Table~15 assigns to that class for the method IRI, entry, statement and proof representation (#mreq("VCQ-MTH-9")).

#table(columns:(auto,1fr),
  table.header([Class],[Definition]),
  [E],[E is a proof method entry in the request.],
  [MP],[MP comprises the method proof bytes for which Verify returns `ok` given the request, entry and statement.],
  [G],[G is a guest program file.],
  [P and V],[Both components implement Supports, EstablishKey, ResultKind, EncodeResult and DecodeResult.],
  [P (prover)],[P also implements Order, GraphName, Commit, Evaluate and Prove.],
  [V (verifier component)],[V also implements DecodeTrustList and Verify.],
)

#rid("ZKVM-1") For each Prove input, P MUST produce a conforming MP for that request, entry and statement or the specified refusal or failure.

#rid("ZKVM-2") For every input to each operation of its class, a product MUST return an output that the algorithm allows for that input.

A #dfn[combination] comprises a configuration, an issuer policy form, a signature mode the suite permits for that form (Table~4) and a query form.

#rid("ZKVM-3") P and V MUST each implement at least one combination with listed keys and hidden signatures. Supports MUST fail unless the product implements a combination matching the entry configuration, the request’s policy and query forms and a listed mode.

Products demonstrate conformance on the vectors of @sec-zkvm-vectors. Each names an operation, combination and approval data (#rref("ZKVM-26"), #rref("ZKVM-35")). Guest vectors test G. Main specification vectors test the method operations called. Products match the stated outputs for operations of their class with combinations and approvals they implement, subject to the positive Prove rule below. Refusals and failures match exactly.

For each listed mode whose combination the product lacks, vectors test for a ResultKind error. If all other checks pass, Supports returns `ok` if any listed mode passes #rref("ZKVM-3") and fails at step 3 otherwise.

For a positive Prove vector, P reproduces all intermediate values including the expected journal. The generated bytes pass Verify with the vector inputs and approvals across implementations of that combination. The recorded receipt and `proofValue` illustrate Prove and are fixed Verify inputs.

= Data Model <sec-zkvm-data>

== Declaration <sec-zkvm-declaration>

*Table 1. Method declaration*

#table(columns:(auto,1fr,3fr),
  table.header([Row],[Item],[Value]),
  [#decl("1")],[IRI],[`urn:sparq:vcq:method:risc0-authenticated-rdf:v5`],
  [#decl("2")],[Proof],[The backend selects the receipt kind.],
  [#decl("3")],[Verifiers],[The holder produces MP alone. Anyone with the request, statement and MP can verify.],
  [#decl("4")],[Queries],[SPARQL 1.2 SELECT, ASK and CONSTRUCT, default graph, simple entailment (#rref("ZKVM-4"), #rref("ZKVM-7"), Table~2)],
  [#decl("5")],[Result kind],[Exact answer (#rref("ZKVM-5"))],
  [#decl("6")],[Trust],[@sec-zkvm-trust and, by configuration, @sec-zkvm-pq],
  [#decl("7")],[Beyond statement],[@sec-zkvm-learns],
  [#decl("8a")],[Compatibility],[The guest reads RDF quads (Table~3). The holder service runs all of Obtain Credential Graph (#mreq("VCQ-ISS-1")). Both Verify Proof RDF conversion and Convert Payload use the #msec("sec-issuance-model") loader. Allow only the two protocol contexts with #mreq("VCQ-DOC-3") digests including `https://www.w3.org/ns/credentials/v2` per #msec("sec-vocab-defs"). On the first attempt to load another context via a credential or node `@context`, a scoped context, `@import` or otherwise, Obtain Credential Graph raises `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [#decl("8b")],[Dataset],[Whole credentials in ascending d order with distinct e and d (#rref("ZKVM-19")), named `g0`, `g1`, … (#rref("ZKVM-20"))],
  [#decl("8c")],[Issuer policy and modes],[Tables 4–5],
  [#decl("8d")],[Credential checks, trust lists and status],[Supports steps 1 and 4 reject these requests.],
  [#decl("8e")],[Limits and capacities],[Table~8 gives evaluation limits. Table~9 fixes additional request limits for this version.],
  [#decl("9")],[Entry],[`verificationKey` encodes the image ID (#rref("ZKVM-10")). Table~7 defines `parameters`.],
  [#decl("10")],[Permitted choices],[Use the G12 round trip (@sec-zkvm-relation) of the form preserving the guest’s order on ties (#rref("ZKVM-6"), #rref("ZKVM-32")).],
  [#decl("11")],[Public inputs and binding],[Image ID and journal (Tables 10, 12)],
  [#decl("12")],[Commitment],[@sec-zkvm-commit],
  [#decl("13")],[`proofValue`],[At most 16777216 bytes of #rref("ZKVM-13") JSON encoded per #mreq("VCQ-DOC-8"), at most 22369623 characters],
  [#decl("14")],[Issuance link],[@sec-zkvm-dataset],
  [#decl("15")],[Possession],[A recipient can forward the presentation. Acceptance establishes that a witness exists. In hidden mode it implies access to issuer signatures subject to B1 error (@sec-zkvm-backends). It does not establish possession after the request (@sec-zkvm-binding).],
  [#decl("16")],[Entry points],[Evaluate, Prove, Verify (Table~14)],
  [#decl("17")],[Soundness, completeness],[@sec-zkvm-soundness],
  [#decl("18")],[Before costly work],[Tables 8–9, row 13 and @sec-zkvm-limits],
  [],[Test vectors],[@sec-zkvm-vectors],
)

== Supported queries and results <sec-zkvm-queries>

#rid("ZKVM-4") P and V MUST admit only SPARQL 1.2 SELECT, ASK or CONSTRUCT #cite("SPARQL12-QUERY") over the method dataset within 8192 UTF-8 bytes. They MUST reject dataset clauses, constructs outside Table~2 (including `GRAPH`) and algebra exceeding 1024 nodes.

Test bytes, dataset clauses, `GRAPH`, templates and paths as written. Apply all other #rref("ZKVM-4") and Table~2 tests to one unoptimized translation tree (#cite("SPARQL12-QUERY") § 18.3). Replace each `ContextSolution` with an empty basic graph pattern (BGP) Z, then simplify `Join(Z,A)` and `Join(A,Z)` to A (#msec("sec-answers"), Definition 5). ToList and ToMultiSet contribute no node, visit or level. They inherit their operand’s certainly bound variables and static emptiness (defined below).

Traverse the tree once from the root. Toward the 1024-node limit, count one node for each pattern operator (one per BGP regardless of size), expression and subexpression (including constants, variables, aggregate operands and order conditions), path and subpath (including IRIs and negated sets). Add one per `EXISTS` or `NOT EXISTS`. Count grouping with aggregates once and combined limit and offset once. Omit aggregates themselves, templates and `VALUES` rows.

Compute the #dfn[certainly bound variables] below, replacing the set with ∅ at each #dfn[statically empty] pattern. A pattern is statically empty (“empty” in the table) exactly when the condition in the last column holds.

#table(columns:(1.1fr,1fr,1fr),
  table.header([Pattern],[Certainly bound variables],[Static emptiness]),
  [BGP or path],[Its variables],[Never],
  [`VALUES`],[Variables bound in every row],[Zero rows],
  [Join],[Union],[Either operand empty],
  [`UNION`],[Intersection],[Both operands empty],
  [`OPTIONAL`, `MINUS`],[Left set],[Left operand empty],
  [`FILTER`],[Operand set],[Empty operand or filter on an `xsd:boolean` literal spelled `false` or `0`],
  [`ORDER BY`, `DISTINCT`, `REDUCED`, `LIMIT`, `OFFSET`],[Operand set],[Empty operand],
  [Projection],[Operand set intersected with projected variables],[Empty operand],
  [`BIND`],[Keep the operand set. Add the target exactly when the expression is a constant or a variable in that set.],[Empty operand],
  [Otherwise],[∅],[Never],
)

*Table 2. Admitted constructs, including in subqueries*

#table(columns:(auto,1fr),
  [Template],[CONSTRUCT with ≤64 triple patterns],
  [Patterns],[BGP (≤64 triple patterns each), group, join, `OPTIONAL` including filter, `UNION`, `MINUS`, `FILTER`, `BIND`, `VALUES` (≤64 variables, ≤4096 rows), subqueries],
  [Paths],[IRI, negated property set, inverse, alternative, sequence, `*`, `+`, `?`. Each match of each sequence member or repetition operand (including `?`) takes at least one step.],
  [Expressions],[Logical, comparison, arithmetic, `sameTerm`, `IN`, `NOT IN`, `IF`, `COALESCE`, `BOUND` and SPARQL 1.2 built-ins except `NOW`, `RAND`, `UUID`, `STRUUID`, `BNODE`, `TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`, `isTRIPLE`, `LANGDIR`, `hasLANG`, `hasLANGDIR`, `STRLANGDIR`],
  [Casts],[`xsd:integer`, `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:string`, `xsd:boolean`, `xsd:dateTime`],
  [`EXISTS`, `NOT EXISTS`],[Nesting is limited to one level. The body contains only BGPs, joins, `UNION`, `FILTER` and `MINUS`. Each inner `BOUND` names a variable outside scope at the existence test.],
  [Grouping],[`GROUP BY` and built-in aggregates. Unless the grouped pattern is statically empty, each aggregate except `COUNT` takes as its operand a constant or a variable certainly bound by that pattern. For a grouping with such an aggregate, visit the grouped pattern. At each visited operator, visit exactly the operands used to derive its set. Allow ≤1024 operators, ≤128 levels below the pattern and ≤64 variables per set before emptiness replacement.],
  [Modifiers],[Projection (≤64 variables), `DISTINCT`, `REDUCED`, `ORDER BY`, `LIMIT`, `OFFSET`],
  [Terms],[IRIs, blank nodes and literals. Only literals without a base direction may carry language tags.],
)

#rid("ZKVM-36") P and G MUST use exactly the recognized datatypes and operator rules of #mreq("VCQ-ANS-7") (#msec("sec-answers")). Apply the most specific SPARQL 1.2 mapping first and `sameValue` only without a mapping.

Use numeric equality for numeric pairs. `"NaN"^^xsd:double = "NaN"^^xsd:double` is false while `sameTerm` returns true. `IN` and `NOT IN` use `=` with its error rules. Joins (including `VALUES`), `DISTINCT`, grouping and `MINUS` use RDF term equality.

Integer and decimal division return exact `xsd:decimal` through 18 fractional digits, otherwise rounded half up to 18 #cite("XPATH-FUNCTIONS-31"). The #dfn[unscaled integer] of a decimal v is $v dot 10^s$ for the least nonnegative integer s that makes the product integral. For quotients use the rounded value. #rref("ZKVM-7") cases 3, 4 and 9 govern other finite overflow. XPath governs infinite operands.

#rid("ZKVM-5") `ResultKind(request, entry, mode)` MUST return _exact answer_ if the product implements the entry configuration with the request’s policy form, query form and the supplied mode. Otherwise it MUST return an error. Check Result (#msec("sec-alg-result")) maps this error to `SIGNATURE_MODE_ERROR`.

#rid("ZKVM-6") The answer MUST follow #msec("sec-answers") over the input dataset. Among #mreq("VCQ-ANS-4") choices, P MUST use the result of the entry’s approved guest on the input Evaluate forms from the request, entry, mode, ordered credentials C and salt. P MUST present the G12 canonical form (@sec-zkvm-relation). An ordered SELECT result MUST have a canonical row order (#msec("sec-canonical-result")).

SELECT is ordered exactly when its algebra root reaches `ORDER BY` through nothing but at most one projection and any number of `DISTINCT`, `REDUCED`, `LIMIT`, `OFFSET` or `BIND` operators. Otherwise only solutions and multiplicities matter.

The starting instant of an `xsd:date` is the `xsd:dateTime` at `00:00:00` on that local date, with zone `Z` when the date has none. Compare dates by those instants using `op:date-equal` and `op:date-less-than` #cite("XPATH-FUNCTIONS-31"). `ORDER BY` uses the main specification’s value order in each requested direction (exact numbers, date starting instants), then compares terms column by column per #msec("sec-canonical-result").

Operators comparing numbers use #cite("SPARQL12-QUERY") § 17.3 promotion and the XPath arithmetic of the promoted type. Comparison alone, including sorting, never triggers #rref("ZKVM-7") cases 3 and 4.

#rid("ZKVM-7") For an admitted query and otherwise valid inputs, G MUST end abnormally exactly when its fixed evaluation meets a procedure case below (#mreq("VCQ-ANS-4"), #mreq("VCQ-ANS-6")). P MUST refuse the whole result and Evaluate MUST raise `RESULT_NOT_PROVABLE_ERROR`. Evaluate tests case 2 on credentials at step 8 of Create Answer Presentation (Create, #msec("sec-alg-create"), #mreq("VCQ-STM-2")).

+ Let f be the canonical bytes preserving solution order on canonical row ties. If its round trip succeeds, let r be the returned bytes. Case 1 applies on a limit failure in the trip or in testing the result limits on either form (@sec-zkvm-statement).
+ `EXISTS` or `NOT EXISTS` occurs and any credential graph contains a blank node.
+ Integer arithmetic, a cast or an aggregate requires an integer operand, intermediate or result outside the range $-2^63$ through $2^63 - 1$.
+ Decimal arithmetic, a cast or an aggregate requires an operand, intermediate or result whose unscaled integer falls outside the range $-2^127$ through $2^127 - 1$, or a `SUBSTR` numeric argument falls outside that range.
+ A date or time requires a year outside 1…1000000000.
+ `=`, `!=`, `<`, `>`, `<=` or `>=` (including `IN` and `NOT IN`) compares two `xsd:date` values, exactly one zoned, starting at most 14 hours apart. Sorting alone does not trigger this case.
+ Evaluation exceeds a work budget of #rref("ZKVM-35").
+ The CONSTRUCT result has no triples, which `resultGraph` cannot carry (Create step 8).
+ Arithmetic including aggregation on finite `xsd:float` or `xsd:double` operands overflows the result type (#cite("XPATH-FUNCTIONS-31") § 4.2).

#rid("ZKVM-35") Only evaluation budgets in the approved guest’s publication (#rref("ZKVM-26")) determine case 7. The declaration MUST name each budget, the resource counted, the counting rule and the bound.

== Credential suites, issuer policy and signature modes <sec-zkvm-suites>

Table~3 follows #mreq("VCQ-MTH-8"), #msec("sec-profile-registry") and MRK. Each two-letter code in Tables 3–4 pairs a policy form (L for listed keys or O for open issuers) with a signature mode (H for hidden or R for revealed). Low, Protocol and Adapter are the three implementation entry points at `93c687c` (Table~14). Native tests run outside the zkVM. Executor tests run compiled guests through journal publication #cite("ZKSPARQL-IMPL"). On 16 December 2026 no published vector on main-specification documents covered any row. Dashes indicate none. The last column grants no support.

*Table 3. Compatibility and missing constructions*

ECDSA means Elliptic Curve Digital Signature Algorithm #cite("VC-DI-ECDSA"). JCS means JSON Canonicalization Scheme and JWS means JSON Web Signature. COSE means CBOR Object Signing and Encryption, where CBOR means Concise Binary Object Representation.

#[
#set text(size:8pt)
#table(columns:(2fr,1fr,1.35fr,1fr,2fr),inset:3pt,
  table.header([Profile and identifier],[Specified],[Implemented],[Tests],[Missing construction]),
  [`vcq:DataIntegrityRdfc` `eddsa-rdfc-2022`],[LH LR OR],[Low LH LR OR, Protocol and Adapter LH],[Native, executor],[—],
  [`vcq:DataIntegrityRdfc` `ecdsa-rdfc-2019` P-256],[LH],[Low and Adapter LH],[Native, executor],[—],
  [`vcq:DataIntegrityRdfc` `ecdsa-rdfc-2019` P-384],[—],[—],[—],[Distinct suite name and guest ECDSA P-384 SHA-384 verification],
  [`vcq:DataIntegrityJcs` `eddsa-jcs-2022`],[—],[—],[—],[The issuer signs two hashes of the JCS JSON. The guest would parse the JSON and convert it to RDF with fixed contexts.],
  [`vcq:DataIntegritySd` `ecdsa-sd-2023`],[—],[—],[—],[The derived proof authenticates a view. It requires a contained-result relation and guest verification.],
  [`vcq:DataIntegritySd` `bbs-2023`],[—],[—],[—],[Same with derived BBS proof],
  [`vcq:JoseCose` `EdDSA`],[—],[—],[—],[The guest would verify Ed25519 on the JWS signing input or COSE signature structure over JSON, parse the payload and convert to RDF with fixed contexts.],
  [`vcq:JoseCose` `ES256`],[—],[—],[—],[Same with ECDSA P-256 SHA-256],
  [`vcq:JoseCose` `ES384`],[—],[—],[—],[Same with ECDSA P-384 SHA-384],
  [`vcq:MerkleRoot` `eddsa-sha256-merkle-2026`],[LH LR OR],[Low LH LR OR, Adapter LH],[Native],[—],
  [`vcq:MerkleRoot` `eddsa-sha256-merkle-salted-2026`],[—],[—],[—],[Rebuild leaves with HMAC-SHA-256 salts derived from tree salt (MRK-16)],
  [`vcq:MerkleRoot` `schnorr-poseidon2-merkle-2026`],[—],[—],[—],[Poseidon2 hashes, Schnorr over Baby Jubjub, #sig("SIG-1") #cite("ZK-SIGNATURE-ALGORITHMS")],
  [`vcq:MerkleRoot` `lms-poseidon2-merkle-2026`],[—],[—],[—],[Poseidon2 hashes and verification of stateful signatures over Poseidon2 (#ssec("sec-sig-hbs"))],
  [`vcq:MerkleRoot` `mldsa44-sha256-merkle-2026`],[—],[—],[—],[Original SHA-256 leaves and root, base key profile with #cite("XMLSCHEMA11-2") timezones, ML-DSA-44 verification. #enc("ENC-4") legacy reading can change leaves (#esec("sec-enc-vec-keys"), first contrasting date-time).],
  [`vcq:MerkleRoot` `schnorr-poseidon2-merkle-pos-2026`],[—],[—],[—],[The guest would compute indexed Poseidon2 hashes, verify Schnorr over Baby Jubjub (#sig("SIG-1")), rebuild both roots from all credential quads and check MRK-53 (`sec-mrk-index`)],
  [`vcq:Columns` `schnorr-poseidon2-columns-v1`],[—],[—],[—],[Column suite deriving projection and page roots from whole credential, recomputing #link("../zk-columnar-credentials/#req-col-16")[COL-16] message and verifying with #link("../zk-columnar-credentials/#req-col-17")[COL-17] challenge under #link("../zk-columnar-credentials/#req-col-24")[COL-24] #cite("ZK-COLUMNAR-CREDENTIALS")],
  [`vcq:VcSdJwt` reserved],[—],[—],[—],[Main profile converting authenticated claims to credential graph],
  [`vcq:SdJwtVc` reserved],[—],[—],[—],[Same claims conversion],
)
]

=== Credential suites <sec-zkvm-suite-registry>

Every credential in a presentation uses the suite selected by the entry (#rref("ZKVM-19"), #rref("ZKVM-24")). Registration specifies the suite name (the proof cryptosuite in Table~4), issuance profile, key type, key bytes, validity rules, signature rule, quad order and labels, proof bytes by mode, policy digest string and guest request number. It defines the signed message m, d and e from the graph and proof configuration, with the tree salt where applicable.

*Table 4. Registered suites (#rref("ZKVM-8"), #rref("ZKVM-19"), #rref("ZKVM-24"))*

Use the Multikey bytes after the two-byte header (#msec("sec-key-conversion")). In hidden mode, G applies the signature rule in the row. In revealed mode, the service runs Check Revealed Signature Records (#msec("sec-alg-records")).

#[
#set text(size:8pt)
#table(columns:(auto,1.4fr,1.4fr,1fr,1fr,auto),inset:3pt,
  table.header([No.],[Name],[Profile],[Key bytes],[Hidden-mode signature rule],[Modes]),
  [0],[`eddsa-rdfc-2022`],[`vcq:DataIntegrityRdfc`],[Ed25519 32],[#rref("ZKVM-29")],[LH LR OR],
  [1],[`eddsa-sha256-merkle-2026`],[`vcq:MerkleRoot`],[Ed25519 32],[#rref("ZKVM-29")],[LH LR OR],
  [2],[`ecdsa-rdfc-2019`],[`vcq:DataIntegrityRdfc`],[Compressed P-256 point 33],[#enc("ENC-14")],[LH],
)
]

*Suites 0 and 2.* Set d and e to SHA-256 of canonical graph N-Quads. The 64-byte `signedMessage` m is c ∥ d (#msec("sec-profile-rdfc") step 4, #cite("VC-DI-EDDSA") #cite("VC-DI-ECDSA")).

*Suite 1.* Compute the root from ordered quad hashes (MRK-15, MRK-17). Both d and m equal the 32-byte MRK-18 signed message computed over the member name, tree salt, quad count, root and c. Set e to H(four-byte big-endian quad count ∥ root). G derives literal values from lexical form, datatype and any language tag (#enc("ENC-5")). Use comparison keys with the member profile's legacy timezone reading (#enc("ENC-4")) only to rebuild leaves. All literals supplied outside leaves, including constants and computed values, use the base key profile with #cite("XMLSCHEMA11-2") timezones. G4 applies #rref("ZKVM-9") to the proof configuration used for c (MRK-50, MRK-52) including MRK-29 and MRK-30.

A revision registers a suite or backend with its interface in a new row of Table~4 or 6 respectively, retaining the method IRI. Changing registered rows, algorithms in @sec-zkvm-algorithms or #rref("ZKVM-24") requires a new method IRI (#mreq("VCQ-MTH-1")).

*Table 5. Authorization rows by issuer policy (#rref("ZKVM-8"), #rref("ZKVM-19"), #rref("ZKVM-22"), #rref("ZKVM-23"))*

Table~4 restricts the modes of each suite.

#table(columns:(auto,auto,1fr),
  table.header([Form],[Modes],[Rows of issuer, method `id` and key]),
  [Listed keys],[Both],[Use one row per authorization entry from Resolve Issuer Policy whose key type matches the suite and whose profiles include the suite profile (#msec("sec-alg-policy"), #mreq("VCQ-AUT-1")).],
  [Open issuers],[Revealed],[Use one row per distinct verification method among the credentials. Order and Commit use issuer records. Verify uses revealed records.],
)

#rid("ZKVM-8") The authorization table MUST contain 1…16 listed or 1…4 open rows with distinct method IRIs and, for open issuers, distinct keys (#mreq("VCQ-AUT-4")). Each IRI MUST fit in 512 UTF-8 bytes. Each key MUST be valid for the suite under #enc("ENC-12") for Ed25519 or #enc("ENC-14") for P-256.

#rid("ZKVM-9") The proof configuration MUST consist solely of the following default-graph triples with one shared blank node as subject. Each predicate MUST occur once except `dcterms:created`, which occurs at most once. This excludes `expires`, `domain`, `challenge` and `previousProof`. A `dcterms:created` value MUST have an `xsd:dateTimeStamp` lexical form #cite("XMLSCHEMA11-2") and MUST meet the restrictions below.

#table(columns:(auto,1fr),
  [`rdf:type`],[IRI `sec:DataIntegrityProof`],
  [`sec:cryptosuite`],[Entry suite name typed `sec:cryptosuiteString`],
  [`sec:verificationMethod`],[IRI],
  [`sec:proofPurpose`],[IRI `sec:assertionMethod`],
  [Optional `dcterms:created`],[`xsd:dateTime` literal with a four-digit year 0001…9999, hour below 24, no fractional seconds and zone `Z`],
)

#rid("ZKVM-29") For 64 bytes to qualify as an Ed25519 signature on m under a key, the key MUST meet #rref("ZKVM-8") and strict #enc("ENC-13") verification MUST return true.

== Backends <sec-zkvm-backends>

A backend registration supplies the operations in #rref("ZKVM-31"), states how the backend meets B1, B3 and B4 and gives the Table~13 assurance for each property. It records B1 and B2 gaps in Table~13 and lists unproved dependencies in @sec-zkvm-assumptions.

#table(columns:(auto,1fr),
  [B1. Knowledge soundness],[For any successful producer, an extractor obtains an input that yields the claimed run on the named program. The backend bounds the probability of extraction failure (the knowledge error). For Groth16, extract a verified succinct receipt first, then apply B1 to it.],
  [B2. Zero knowledge],[Given the journal, the other public inputs and the observations in @sec-zkvm-learns, a simulator can reproduce the verifier's view of the proof.],
  [B3. Public input binding],[The verifier checks the proof against a claim digest covering the image ID, the exit status and the SHA-256 digest of the journal. Under collision resistance, an accepted receipt fixes the program and every byte of the journal.],
  [B4. Public verification],[By construction, anyone with the public parameters can verify the self-contained receipt in one check.],
)

#rid("ZKVM-31") P and V MUST use the selected Table~6 backend through these operations. Both MUST treat identifiers outside Table~6 as unavailable. V needs only ImageId and VerifyReceipt.

#table(columns:(auto,1fr),
  [`ImageId(file)`],[Compute the image ID or fail.],
  [`Execute(file,input)`],[Run the file on the guest input. Return the journal on normal completion. Otherwise report an abnormal end.],
  [`ProveRun(file,input)`],[Produce the backend receipt for this run or fail.],
  [`VerifyReceipt(imageId,receipt)`],[Disable development mode. Use the default 3.0.6 parameters for the receipt kind. Return the journal exactly when the kind matches and verification confirms the image, normal termination with code 0 and publication of that journal. Otherwise fail.],
)

*Table 6. Backends*

Each backend pairs with every Table~4 suite under #rref("ZKVM-34").

#table(columns:(1fr,1.3fr,1fr),
  table.header([Proof],[Setup],[Status]),
  table.cell(colspan:3)[`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:succinct`],
  [Succinct hash-based recursion],[Public values only],[Specified and implemented],
  table.cell(colspan:3)[`urn:sparq:vcq:backend:risc0-zkvm:3.0.6:groth16`],
  [Groth16 pairing proof of succinct verification],[Public reference string #cite("RISC0-CEREMONY"). Soundness requires at least one participant to discard their secret.],[The specified backend has no sparq entry point at `93c687c`.],
)

== In-proof hash <sec-zkvm-hash>

The suite fixes the document, proof configuration, RDFC signature input, Merkle tree and signature hashes. RDFC-1.0 fixes the canonicalization hashes. #mreq("VCQ-DOC-9") defines the request digest h. The zkVM fixes the image ID, B3 and receipt hashes.

#note[#cite("ZKSPARQL-TEE") reuses this journal with SHA-256 pending separate selection and binding.]

#rid("ZKVM-33") For each digest below that a product computes, it MUST hash the specified preimage with the effective entry H (P and V) or its sole H (G) (#mreq("VCQ-HASH-1"), #mreq("VCQ-HASH-2")). The guest request has no hash selector.

#table(columns:(auto,1fr),
  [P, V],[Artifact digest in EstablishKey and open-issuer nonce],
  [P, G],[Suite 1 identity and dataset commitment],
  [P, V, G],[Policy and guest request digests],
)

#rid("ZKVM-34") The effective in-proof hash MUST be `urn:sparq:vcq:hash:sha-256` #cite("FIPS180-4"). Supports and EstablishKey MUST fail for any other effective value. Every approved guest implements SHA-256. Using the main specification's `urn:sparq:vcq:hash:poseidon2-bn254` #cite("POSEIDON2") for these digests changes #rref("ZKVM-24") and Verify, requiring a new method IRI.

The approved image and expected journal bind the effective H #cite("ZKSPARQL-SECURITY") (Configuration binding).

== Proof method entry <sec-zkvm-entry>

#rid("ZKVM-10") Decoded `verificationKey` MUST equal the 32 bytes of eight little-endian image ID words in zkVM order.

#rid("ZKVM-11") The JSON object `parameters` MUST contain `backend`, `artifactDigest` and `cryptosuite` and no other members except optional `inProofHash` and `limits`. Each member MUST have the type and value specified in Table~7.

*Table 7. Entry parameters*

#table(columns:(auto,auto,1fr),
  [`backend`],[String],[Table~6 identifier],
  [`artifactDigest`],[String],[32-byte H(entire guest file) encoded per #mreq("VCQ-DOC-8")],
  [`cryptosuite`],[String],[Table~4 name],
  [`inProofHash`],[String],[#msec("sec-in-proof-hash") identifier per #rref("ZKVM-34"). Defaults to SHA-256.],
  [`limits`],[Object],[Defaults to all Table~8 maxima.],
)

#rid("ZKVM-12") A present `limits` object MUST contain exactly the Table~8 members. Each value MUST be an integer from 1 through its maximum.

*Table 8. Evaluation limits (#rref("ZKVM-12"), #rref("ZKVM-7"), #rref("ZKVM-24"))*

`datasetBytes` and `datasetQuads` are dataset limits, `canonHashCalls` and `canonPermutationSteps` are work limits and the other four are result limits.

#table(columns:(auto,1fr,auto),
  table.header([Member],[Count],[Maximum]),
  [`datasetBytes`],[Dataset text bytes],[65536],
  [`datasetQuads`],[Dataset lines across credentials],[256],
  [`resultRows`],[SELECT solutions including duplicates],[4096],
  [`canonQuads`],[SELECT result table or CONSTRUCT graph triples],[32768],
  [`canonInputBytes`],[Count the bytes of those triples as dataset lines, including each line feed (LF). SELECT uses `value<n>` by first occurrence and `row<n>` by solution index, both from zero. When SELECT builds no result table, count zero triples and zero bytes. CONSTRUCT uses the canonical labels of the result under test.],[1048576],
  [`canonHashCalls`],[In one RDFC-1.0 run, take the input quads in code point order of their `canonInputBytes` lines. Count every Hash N-Degree Quads call, including recursion. Keep lists of blank node identifiers in insertion order. Visit the permutations in #cite("RDF-CANON") § 4.8.3 in lexicographic order of list positions. At steps 5.4.4.3 and 5.4.5.5, also skip a permutation when the path equals the chosen path and members remain to append.],[64],
  [`canonPermutationSteps`],[Permutations visited in that run, each once, including skipped permutations],[1048576],
  [`canonOutputBytes`],[For CONSTRUCT, count the canonical N-Quads bytes. For SELECT, add the bytes of the variable names, one byte per solution, all bound cell bytes and one byte per unbound variable per solution.],[1048576],
)

For the #dfn[limits text] (#rref("ZKVM-12"), #rref("ZKVM-15")), replace each bracketed name and its brackets in this exact single line with the effective decimal value.

#[
#show raw.where(block: true): it => context {
  if target() == "html" { it } else {
    block(it.text.split(",").map(part => raw(part)).join([,#linebreak()]))
  }
}
```
{"dataset":{"max_dataset_bytes":<datasetBytes>,"max_triples":<datasetQuads>,"max_rows":<resultRows>,"max_named_graphs":16},"canonicalization":{"max_quads":<canonQuads>,"max_input_bytes":<canonInputBytes>,"max_output_bytes":<canonOutputBytes>,"max_hndq_calls":<canonHashCalls>,"max_permutation_steps":<canonPermutationSteps>},"describe":"OutgoingBlankNodeClosure"}
```
]

*Table 9. Guest capacities (#rref("ZKVM-15"), #rref("ZKVM-18"), #rref("ZKVM-24"))*

Only numbered maxima enter the policy digest. Count graph and proof configuration bytes in N-Quads.

#table(columns:(auto,1fr,auto),
  table.header([Index],[Capacity],[Maximum]),
  [1],[Credentials per presentation (minimum one)],[4],
  [2],[Authorization rows],[16],
  [3],[Bytes per issuer or method IRI],[512],
  [4],[Bytes per credential graph],[8192],
  [5],[Bytes per proof configuration],[2048],
  [6],[Bytes across all graphs and proof configurations],[32768],
  [7],[Quads per graph],[128],
  [8],[Quads per proof configuration],[8],
  [9],[Quads across credential graphs],[256],
  [10],[Quads canonicalizing one graph or proof configuration],[128],
  [11],[Its input bytes],[16384],
  [12],[Its output bytes],[20480],
  [13],[Its Hash N-Degree Quads calls],[64],
  [14],[Its permutations],[1048576],
  [],[Query bytes],[8192],
  [],[Guest input bytes],[65152],
)

== Proof representation <sec-zkvm-proof>

#rid("ZKVM-13") MP MUST be at most 16777216 bytes of UTF-8 JSON #cite("RFC8259") with one outer object whose sole member is `receipt`. That value MUST be a receipt of the selected kind accepted by Serde `Receipt` 3.0.6 #cite("RISC0-ZKVM") when `serde_json` 1.0.151 #cite("SERDE-JSON") reads the entire proof with default options. These versions fix `inner`, `journal`, `metadata`, nested encodings, depth from the outer object and handling of unknown or repeated nested names. Verify MUST reject extra or repeated outer members and trailing bytes.

For n bytes `proofValue` is `u` plus `ceil(4n/3)` characters (#mreq("VCQ-DOC-8")). JSON whitespace and metadata allow several proofs to verify for one statement, so nothing relies on proof uniqueness. VerifyReceipt uses the entry image and hashes the journal. Only the verifier parameter digest in metadata affects Verify. VerifyReceipt requires equality with the digest in the inner receipt.

#rid("ZKVM-38") For Groth16, P MUST output the bytes `to_vec` #cite("SERDE-JSON") returns for a type with derived Serde support and a single field `receipt` of the pinned `Receipt` type. The field holds the receipt with its inner claim pruned to the digest. Each proof byte appears as a decimal number.

== Method-specific encodings <sec-zkvm-encodings>

=== Word encoding <sec-zkvm-words>

The word encoding and the hash inputs start from the same typed values.

#rid("ZKVM-14") The #dfn[word encoding] MUST follow the type rules below. P, V and G MUST use it. For byte output, concatenate `u32le` of successive words.

#table(columns:(auto,1fr),
  [Integer 0…4294967295],[One word],
  [Boolean],[1 true, 0 false],
  [Fixed bytes],[One word per byte holding its value],
  [Variable bytes],[Byte count word followed by one word per byte],
  [String],[UTF-8 byte length word then four bytes per word, low byte first. Zero unused high bytes.],
  [List],[Count word then members in order],
  [Optional],[Word 0 for absence or 1 followed by value],
  [Choice],[Alternative number word then members in order],
  [Record],[Member encodings in declared order],
)

#note[A digest occupies 32 raw hash-input bytes, 128 fixed-array bytes (`AB` becomes `AB 00 00 00`) or `u` plus 43 document characters.]

=== Guest request and its digests <sec-zkvm-guest-request>

In the guest request, encode the effective limits as ten words (#rref("ZKVM-14"), #rref("ZKVM-18"), #rref("ZKVM-24")) in the order `datasetBytes`, `datasetQuads`, `resultRows`, 16, `canonQuads`, `canonInputBytes`, `canonOutputBytes`, `canonHashCalls`, `canonPermutationSteps`, 0 (`OutgoingBlankNodeClosure`).

Table~4 numbers select these policy strings (#rref("ZKVM-15")).

#[
#set text(size:8pt)
#table(columns:(auto,1fr),
  [0],[`eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod`],
  [1],[`eddsa-sha256-merkle-2026:sha-256-merkle:comparison-keys-v1:ed25519-strict:assertionMethod`],
  [2],[`ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod`],
)
]

#rid("ZKVM-15") The policy digest MUST equal H of these bytes concatenated in order.

+ Start with `tag(sparq:proved-evaluator:authenticated-rdf:policy:v5)`.
+ Append `frame` of the suite string.
+ Append `frame(hashed-canonical-default-graph-union:per-credential-blank-scope)`.
+ In revealed mode only, append `frame(signature-mode:revealed)`.
+ Append `u64le` of each numbered Table~9 maximum in order.
+ Append `frame` of the limits text.
+ Append `u32le` of the authorization row count.
+ Visit the rows in ascending UTF-8 byte order of verification method IRI. For each, append `frame(issuer IRI) ∥ frame(method IRI)` followed by the raw Table~4 key bytes.

#rid("ZKVM-16") The guest request digest MUST equal H of these bytes concatenated in order.

+ Start with `tag(sparq:proved-evaluator:authenticated-rdf:request:v5)`.
+ Append `u32le(5)`.
+ Append the 32 policy digest bytes.
+ Append `frame` of the request’s query text.
+ For an agreed commitment, append byte `0x01` and its 32 bytes. For holder-chosen credentials, append byte `0x00`.
+ Append the 32 nonce bytes.

=== Records, journal and guest input <sec-zkvm-journal>

*Table 10. Fields in encoding order (#rref("ZKVM-14"), #rref("ZKVM-17"), #rref("ZKVM-18"))*

A field given as a number of bytes uses the fixed-bytes encoding. Dataset choices reverse the presence convention of #rref("ZKVM-16").

#table(columns:(auto,auto,1fr),
  table.header([Record],[Field],[Encoding]),
  [Guest input],[Guest request],[Guest request record],
  [],[Credentials],[List of credential records],
  [],[Salt],[32 bytes for the dataset commitment],
  [Guest request],[Version],[Integer 5],
  [],[Query],[Query text string],
  [],[Dataset],[Choice 0 with 32 agreed commitment bytes or 1 holder-chosen without members],
  [],[Evaluation limits],[Ten words per @sec-zkvm-guest-request],
  [],[Authorization table],[List in any order of records containing issuer IRI string, method IRI string and key as variable-length bytes],
  [],[Suite],[Table~4 choice without members],
  [],[Mapping],[Word 0],
  [],[Signature mode],[Choice 0 hidden or 1 revealed without members],
  [],[Nonce],[32 bytes],
  [Credential],[Document],[Graph N-Quads string, one quad per line],
  [],[Proof configuration],[N-Quads string],
  [],[Proof bytes],[Variable-length bytes per Table~11],
  [Journal],[Version],[Integer 5],
  [],[Guest request digest],[32 bytes],
  [],[Dataset commitment],[32 bytes],
  [],[Dataset],[Word 0 agreed or 1 otherwise],
  [],[Result],[Choice 0 SELECT, 1 ASK or 2 CONSTRUCT (@sec-zkvm-statement)],
  [],[Signed messages],[List of records (method IRI string, signed message as variable-length bytes), empty in hidden mode],
)

#rid("ZKVM-17") Journal bytes MUST encode exactly one journal record per #rref("ZKVM-14").

*Table 11. Credential proof bytes under Table~4 (#rref("ZKVM-18"), #rref("ZKVM-24"))*

#table(columns:(auto,1fr,1fr),
  table.header([Suite],[Hidden],[Revealed]),
  [RDFC],[64-byte issuer signature],[Empty],
  [Merkle],[64-byte issuer signature ∥ 32-byte tree salt],[32-byte tree salt],
)

#rid("ZKVM-18") The guest input MUST encode exactly one guest input record under #rref("ZKVM-14") within 65152 bytes. Each proof configuration and RDFC document MUST use canonical N-Quads #cite("RDF-CANON"). RDFC document language tags MUST be lowercase. Merkle documents MUST use strictly ascending leaf order, leaf blank node labels and one canonical N-Quads quad per LF-terminated line #cite("RDF12-N-QUADS"), without `UCHAR` in any IRI. Every such IRI restriction includes datatype IRIs and IRIs inside triple terms. Build Input Dataset (#msec("sec-alg-dataset")) step 3 and G3 count document and proof configuration lines and bytes against Table~9.

= Algorithms <sec-zkvm-algorithms>

Under #rref("ZKVM-2") follow #msec("sec-operations") (#mreq("VCQ-MTH-2")) and #msec("sec-alg-conventions"). Validate Query Request (#msec("sec-alg-validate")) supplies the stored request's validated form (request). Its digest is h. The selected entry supplies the suite and backend. Run steps in order. A failing step ends the operation. The main caller raises its specified error. The method defines no Derive. Create step 6 passes whole credentials unchanged. Build Input Dataset (Build) step 1 rejects secured views.

== Supports <sec-zkvm-supports>

Run `Supports(request, entry)` before credential selection. Admit Proof Method Entry (#msec("sec-alg-admit")) maps a credential-check failure to `UNSUPPORTED_CREDENTIAL_CHECK_ERROR` and others to `PROOF_METHOD_NOT_ADMITTED_ERROR`.

+ Fail on a credential check if the request includes `holderBinding`, `statusPolicy`, `validityTime` or `earliestCreated`.
+ Fail if the entry violates #rref("ZKVM-10"), #rref("ZKVM-11"), #rref("ZKVM-12") or #rref("ZKVM-34").
+ Fail unless the product meets the #rref("ZKVM-3") admission test.
+ Fail on trust-list references.
+ Fail unless some trust requirement names the suite profile and the request `cryptosuite` list includes the suite name.
+ For listed keys build the Table~5 authorization table and enforce #rref("ZKVM-8"). In either form fail if h or the @sec-zkvm-statement nonce is all zero.
+ Fail if the request includes `inputCommitment` and lists multiple signature modes (#mreq("VCQ-REQ-20")).
+ Fail on queries outside #rref("ZKVM-4").
+ Fail if `maxPresentationBytes` is zero or if `maxResultSize` is zero for ASK or CONSTRUCT.
+ Return `ok`.

== DecodeTrustList <sec-zkvm-decode>

`DecodeTrustList(request, entry, bytes)` always returns an error.

== EstablishKey <sec-zkvm-key>

If `EstablishKey(request, entry)` fails, Admit Proof Method Entry raises `VERIFICATION_KEY_MISMATCH_ERROR`.

+ Require 32 decoded `entry.verificationKey` bytes and `entry.parameters` satisfying #rref("ZKVM-11") and #rref("ZKVM-34").
+ Find an approved program by `parameters.artifactDigest` or fail. Require its recorded H to match entry H.
+ Obtain file bytes or fail. Before parsing require H(file) to equal `artifactDigest`.
+ Compute ImageId(file) or fail. Require its #rref("ZKVM-10") encoding to equal `entry.verificationKey`.
+ Return `ok`.

#rid("ZKVM-26") P and V MUST approve only files their operators judge to conform to #rref("ZKVM-24") with one H. Both MUST obtain the file, artifact digest, image ID, H and #rref("ZKVM-35") declaration from one publication.

#rid("ZKVM-27") P MUST run Execute and ProveRun only on approved files.

== Order <sec-zkvm-order>

At Build step 1 the holder service retains each graph and issuer record from Obtain Credential Graph, the proof configuration from the suite’s Verify Proof and the Merkle tree salt, if applicable, from MRK-44 step 5. It passes them to Order and includes them in the witness for Evaluate and Prove. Build step 2 calls `Order(request, entry, mode, credentials)` with the chosen mode. Failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("ZKVM-19") Order MUST perform these steps sequentially, returning sequence C or failure.

+ Require at least one credential. In each issuer record, require `profile` to match the suite profile and `identifier` to match the suite name.
+ Enforce #rref("ZKVM-9") and #rref("ZKVM-21").
+ Compute m, d and e according to the suite. In either mode, require m to equal the issuer record's `signedMessage`. Fail on any repeated e or repeated d.
+ In hidden mode, require a valid suite signature on each m under the corresponding issuer record’s key.
+ For open issuers, require the same `issuer` and key for every occurrence of a method `id`.
+ Build the authorization table per Table~5 and enforce #rref("ZKVM-8").
+ Return credentials sorted lexicographically by ascending unsigned bytes of d.

Build step 3 enforces the applicable limits of Tables 8 and 9.

The identity check rejects repeated credentials even across different tree salts (#mreq("VCQ-DAT-5"), #cite("ZKSPARQL-SECURITY"), Credential identity and issuance).

== GraphName, the dataset text and the issuance link <sec-zkvm-dataset>

#rid("ZKVM-20") `GraphName(request, entry, i)` MUST return a blank node labelled `g` plus decimal i, starting at `g0`.

#rid("ZKVM-30") Build step 3 MUST prefix each blank node label in credential graph i with `k`, decimal i and `_`. Use canonical labels for RDFC suites and leaf labels for the Merkle suite.

For the dataset text, process credentials in C order and their quads in #rref("ZKVM-18") order, one line per quad. For each quad, write the subject, predicate and object in canonical N-Triples #cite("RDF12-N-TRIPLES") separated by single spaces. Append a space, a full stop and LF. Apply #rref("ZKVM-30"). Exclude `UCHAR` in IRIs. Write language tags in lowercase (Convert Payload step 4). A quad shared by several credentials gives one line per occurrence. G queries the set of triples as the default graph (#msec("sec-input")). The method builds neither named graphs nor the issuer graph `vcq:verifiedIssuers` (#mreq("VCQ-DAT-1")).

G5, G6 and G11 use the same complete set of credential quads for the signed message and the query (#mreq("VCQ-ISS-4"), #msec("sec-conversion")). #rref("ZKVM-21") covers Convert Payload steps 4–6. For the profile steps and Convert Payload steps 1–3 on JSON outside G, the holder service follows Table~1 row 8a and V relies on the issuer premise (@sec-zkvm-trust).

#rid("ZKVM-21") Order and Prove MUST fail for a credential in any of the following cases.

- The graph or proof configuration contains a named-graph quad, triple term or base-direction literal.
- The graph uses the predicate `sec:proof`, `sec:proofValue` or `vcq:verifiedIssuer`.
- The number of nodes of type `cred:VerifiableCredential` in the graph differs from one.
- That node has zero or multiple `cred:issuer` values, its issuer differs from the row issuer IRI, or it has no `cred:credentialSubject` value.
- In suite 1, a literal in the graph or proof configuration has a lexical form containing a code point forbidden by MRK-62 after decoding N-Quads escapes.

== Commit <sec-zkvm-commit>

`Commit(request, entry, policy, mode, C, salt)` takes the resolved policy, C with issuer records and a nonzero 32-byte salt. It returns a 32-byte commitment k or fails.

#rid("ZKVM-28") For holder-chosen credentials, P MUST draw 32 fresh uniform bytes per presentation from a source suitable for generating keys and MUST redraw all-zero values. For an agreed commitment, P MUST use its salt. Commit MUST fail on an all-zero salt.

#rid("ZKVM-22") Commit MUST return H of the following concatenation. Build the Table~5 rows from the policy and issuer records. Compute the policy digest under #rref("ZKVM-15") using those rows, the selected mode, the entry suite and the entry limits.

+ For all suites, start with `tag(sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5)`.
+ Append the policy digest, the salt and `u32le(count(C))`.
+ Append d ∥ c for each credential in C order.

The #dfn[committed data] (#mreq("VCQ-STM-3")) comprise whole graphs as d inputs and proof configurations as c inputs in C order. They fix the signed message, issuer IRI via `cred:issuer` and verification method via the proof configuration. The policy digest covers the key. The commitment excludes signatures and source JSON. Of the request values, Commit reads only the resolved policy and entry parameters. An agreed input reuses the same mode, suite, limits, rows and H (#mreq("VCQ-REQ-20")).

Commit matches full disclosure #cite("ZKSPARQL-DISCLOSURE") given identical salt, canonical documents and proof configurations, the same cryptosuite, hidden mode, the same effective H, maximal evaluation limits (`EVALUATION`) and the same key table. Tables agree if every trust requirement listing a suite-type key names `vcq:DataIntegrityRdfc`.

== EncodeResult, DecodeResult and the expected journal <sec-zkvm-statement>

For statement x (#msec("sec-statement")), `x.result` holds `CanonicalResult` bytes (#msec("sec-canonical-result")), canonical JSON for SELECT or ASK and canonical default-graph N-Quads for CONSTRUCT. Result alternative 0 holds a string list `vars`, an order word and a list of tuples. Each tuple is a list of optional strings. Alternative 1 holds a boolean and alternative 2 holds a string.

*EncodeResult(request, entry, r)* returns #rref("ZKVM-14") result member bytes. Fail if the canonical bytes are unreadable for the query form.

+ For ASK, return alternative 1 with `boolean` from r.
+ For CONSTRUCT, return alternative 2 with r as UTF-8 text.
+ For SELECT, take `head.vars` as `vars`. Read `results.bindings` in order as solutions binding variables to terms.
+ If any solution binds a blank node, build the result table.
  + For each distinct bound blank node b, create a fresh blank node $v_b$. Add ($v_b$, `t:type`, `t:Value`). Assign labels `value<n>` by first occurrence in solution order, then in `vars` order (Table~8).
  + Number solutions i in input order and positions j in `vars` order from zero. Write decimal indices without leading zeros throughout.
  + For each solution occurrence i, including repeats, create a fresh blank node $r_i$ labelled `row<i>`. Add ($r_i$, `t:type`, `t:Row`). For ordered SELECT add ($r_i$, `t:index`, i typed `xsd:integer`).
  + For each binding at j, add ($r_i$, the `t:column` IRI extended by j, the bound term with b replaced by $v_b$).
  + Canonicalize the table with RDFC-1.0 and retain the issued labels. Exceeding either work limit gives a limit failure.
+ Form a tuple per solution in `vars` order. Encode unbound positions as absent strings. Use canonical N-Triples term strings without IRI `UCHAR`, writing b as `_:` plus the canonical label of $v_b$.
+ For unordered SELECT only, sort the tuples lexicographically. At each position, sort absent values first and cells in ascending UTF-8 byte order. Keep duplicates.
+ Return alternative 0 with `vars`, word 1 if ordered or 0 otherwise, and tuples.

*DecodeResult(request, entry, bytes)* returns canonical result bytes or fails.

+ Read exactly one #rref("ZKVM-14") result member. Fail on malformed bytes or on an alternative that does not fit the query form.
+ For alternative 1, return CanonicalResult of the ASK boolean. For alternative 2, parse the string as N-Quads. Require at least one triple and no named graph. Compute CanonicalResult with lowercase language tags. Exceeding either work limit gives a limit failure. Require the result to equal the string's UTF-8 bytes and return those bytes.
+ For alternative 0, require `vars` to match the main specification’s list for the query and the order word to match EncodeResult step 7. Require each tuple to have one position per variable.
+ Read each tuple as one solution. Leave absent positions unbound. Parse cells as terms. Identical `_:` labels denote the same blank node. Require exact canonical N-Triples spelling without IRI `UCHAR`.
+ For ordered SELECT, require Check Result's canonical row order if all order conditions are variables in `vars`. For other ordered results retain tuple order (G11–G12).
+ For unordered SELECT, sort solutions into the main specification's canonical row order, preserving tuple order on ties.
+ Label blank nodes `b0`, `b1`, … by first occurrence in solution order, then in `vars` order. Return CanonicalResult for SELECT.

*Test result limits(request, entry, r)* reports a limit failure if any applicable result limit is exceeded. For SELECT, test `resultRows` on the solutions in the order of r, `canonQuads` and `canonInputBytes` on the result table, and `canonOutputBytes` on names, solutions, cells and unbound positions per Table~8. For CONSTRUCT, test `canonQuads`, `canonInputBytes` and `canonOutputBytes` on the graph, its lines and the bytes of r, respectively.

G applies all eight Table~8 limits. V applies the work limits only at EncodeResult step 4 and DecodeResult step 2.

The normal-form and result-limit tests propagate encoding and decoding failures. All failures in #rref("ZKVM-23") propagate to the caller. Preserve limit failures as such. Evaluate step 6 and Prove step 3 translate these failures to `PROOF_CREATION_ERROR`. At Verify step 4 they cause failure and the service raises `METHOD_PROOF_ERROR` (#mreq("VCQ-MTH-10")).

#rid("ZKVM-32") On success Evaluate MUST return the normal form r from G12. Verify MUST fail for any result outside normal form.

For a fixed request and entry, EncodeResult is injective on accepted results (distinct encodings) and successful round trips are idempotent (a second trip succeeds with the same output) (assumed, SA1, #mreq("VCQ-MTH-10"), #cite("ZKSPARQL-SECURITY"), Result encoding).

The nonce equals h for listed keys and H(`tag(sparq:proved-evaluator:authenticated-rdf:open:v5)` ∥ h) for open issuers.

*Form guest request(request, entry, mode, table)*

+ Enforce #rref("ZKVM-8") and reject all-zero h.
+ Compute the nonce and reject all-zero output.
+ Return the Table~10 guest request with version 5, the query text, the dataset choice from `request.inputCommitment` and its presence, entry limits, the table, entry suite, mapping 0, mode and nonce.

*Check statement(request, entry, x)* fails if the query violates #rref("ZKVM-4"). Require `x.request` to have digest h and `x.entry` to equal entry, the unique request entry whose `method` is the Table~1 IRI (#mreq("VCQ-REQ-14")). Require `x.policy` equal to the request’s resolved policy and `x.resultKind` equal to `ResultKind(request, entry, x.signatureMode)`. In hidden mode, require an empty `x.revealedRecords` list. In revealed mode, require each `credentialIndex` in `x.revealedRecords` to equal its zero-based position.

#rid("ZKVM-23") P and V MUST compute the expected journal for request, entry and x as follows.

+ For listed keys, build the Table~5 rows from `x.policy`. For open issuers, build them from `x.revealedRecords` and reject inconsistent issuers or keys for the same method `id`.
+ In each revealed record require `securingMechanism` equal to the suite profile, `cryptosuite` equal to its name and `signedMessage` equal in length to m.
+ Form the guest request with `x.signatureMode` and this table. Fail on error.
+ In hidden mode, use an empty list. In revealed mode, list the pairs (method IRI, `signedMessage`) in increasing order of `credentialIndex`.
+ Require `x.result` in normal form.
+ Return #rref("ZKVM-17") bytes for (5, #rref("ZKVM-16") digest, `x.inputCommitment`, guest request dataset word, `EncodeResult(request, entry, x.result)` member, step 4 list).

*Table 12. Statement checks and inputs (#rref("ZKVM-23"), #rref("ZKVM-25"), #rref("ZKVM-32"))*

The field checks follow #mreq("VCQ-STM-4") and #mreq("VCQ-STM-6").

#table(columns:(auto,1fr),
  table.header([Field],[Bound by]),
  [`request`],[The service compares `requestDigest` with h. Verify step 3 checks the digest. The guest request digest covers the nonce and query.],
  [`entry`],[The service takes the entry from the stored request (#mreq("VCQ-STM-5")). Verify step 3 checks equality with the selected entry. The image ID fixes the program and H. The backend determines the receipt check and the policy digest covers the suite and limits.],
  [`policy`],[Verify step 3 checks the resolved policy. For listed keys, the policy digest covers the rows and h covers the rest. For open issuers, the policy is the constant `open` and the rows come from the revealed records. The nonce identifies the policy form.],
  [`inputCommitment`],[The journal contains the commitment. For agreed inputs, the guest request digest also covers it.],
  [`result`],[The journal encodes the result in its result member. Verify checks normal form.],
  [`signatureMode`],[The policy digest covers the mode. The journal lists messages only in revealed mode.],
  [`revealedRecords`],[Check Revealed Signature Records supplies the checked records. Verify step 3 checks the indices or the empty list. The journal fixes the count, method IRIs and messages. #rref("ZKVM-23") step 2 checks the profile and suite. For open issuers, the rows fix the issuer and key. `signatureValue` and `controller` lie outside x.],
  [`resultKind`],[Verify step 3 checks the result kind against ResultKind (#rref("ZKVM-5")).],
)

== Evaluate and Prove <sec-zkvm-prove>

The holder service runs `Evaluate(request, entry, policy, mode, C, salt)` with the resolved policy for consent. It returns canonical result bytes r with k if available, or an error. The #dfn[witness] comprises ordered credentials with graphs, proof configurations, issuer records, signatures, applicable tree salts and the dataset salt.

The #dfn[input conditions] are G1–G5, G7, G8, G10, the G6 signature check in hidden mode and the G9 equality check if the guest request specifies agreement (@sec-zkvm-relation).

#rid("ZKVM-37") P MUST bound every Execute and ProveRun by the total session cycles the zkVM reports for the call’s single guest input. P MUST fix the bound per configuration before its first Evaluate or Prove. Both calls on one input share the bound. Reaching it causes `PROOF_CREATION_ERROR`.

Create step 8 runs Evaluate with the step 9 salt. It applies all its result checks to r, including size and whether `resultGraph` can carry a CONSTRUCT result. It propagates Evaluate errors. Step 9 alone compares k with an agreed commitment. A missing or unequal k then raises `INPUT_COMMITMENT_MISMATCH_ERROR`.

*Evaluate* raises `RESULT_NOT_PROVABLE_ERROR` on refusal and `PROOF_CREATION_ERROR` on creation failure.

+ For a query passing #rref("ZKVM-4"), refuse first if C meets #rref("ZKVM-7") case 2. Run Supports then EstablishKey. Either error causes creation failure.
+ Run `Commit(request, entry, policy, mode, C, salt)`. On failure leave k absent.
+ Form the Table~10 credential records with Table~11 proof bytes per #rref("ZKVM-18"). Any error, #rref("ZKVM-9") or #rref("ZKVM-21") violation or exceeded capacity causes creation failure.
+ Form the guest request (@sec-zkvm-statement) with Table~5 rows in ascending UTF-8 byte order of method IRI. Use the dataset choice for holder-chosen credentials even for an agreed commitment. If Commit failed, substitute a temporary nonzero 32-byte salt drawn uniformly at random and keep k absent. Encode the guest request, records in C order and salt. Any error or #rref("ZKVM-18") violation causes creation failure.
+ Execute the approved file on this input. Reaching the #rref("ZKVM-37") bound causes creation failure. Any other abnormal end causes refusal.
+ Run DecodeResult on the journal result member to get r. Any error, failed normal-form or result-limit test, or journal commitment differing from a present k causes creation failure.
+ Return r and any k.

When the agreed commitment matches, both guest runs refuse or both publish the same result member #cite("ZKSPARQL-SECURITY") (Consent and fixed evaluation).

*Prove*

After consent, Create step 12 calls `Prove(request, entry, x, witness)` without method release approval (#msec("sec-operations")). Create raises `RESULT_NOT_PROVABLE_ERROR` on refusal and `PROOF_CREATION_ERROR` on failure.

+ For a query passing #rref("ZKVM-4"), refuse first if witness C meets #rref("ZKVM-7") case 2. Check the statement or fail. Repeat Evaluate steps 1, 3 and 4 with the witness, `x.policy`, `x.signatureMode`, the unchanged witness salt and the dataset choice from `request.inputCommitment`. Fail on error or unmet input conditions.
+ Execute the approved file on that input. Reaching the bound causes failure. Any other abnormal end causes refusal (#mreq("VCQ-ANS-6")).
+ Test the result limits and normal form of `x.result`. Fail if either test fails. Compute the expected journal J per #rref("ZKVM-23"). Fail on error or any byte difference between the execution journal and J.
+ Disable development mode. Run ProveRun on the same approved file and input. Fail on error or reaching the bound.
+ Run VerifyReceipt with the entry’s image ID and the receipt. Fail on error or journal bytes differing from J.
+ Serialize per #rref("ZKVM-13") and, for Groth16, #rref("ZKVM-38"). Fail on error or excessive length.
+ Return serialized bytes.

Both operations report the first refusal or failure. #cite("ZKSPARQL-TEE") shares case 2 precedence.

== The conditions on a guest program <sec-zkvm-relation>

#rid("ZKVM-24") G MUST end normally with journal J only if G1–G10 and G12 hold, plus G11 for queries passing #rref("ZKVM-4"). For those queries G MUST decide in this order.

+ If input conditions fail, end abnormally without publication.
+ Otherwise if #rref("ZKVM-7") applies, end abnormally without publication.
+ Otherwise end normally publishing J per G6, G9, G11 and G12.

Once the input conditions hold, G MUST use one fixed procedure to select the candidate result R, order its solutions and decide #rref("ZKVM-7") cases from the query, dataset text and evaluation limits alone.

#table(columns:(auto,1fr),
  [G1],[The input meets #rref("ZKVM-18") and has version 5. Its Table~4 suite supports its signature mode.],
  [G2],[Nonce and salt each contain a nonzero byte. Enforce #rref("ZKVM-12") and common #rref("ZKVM-8") tests (1…16 rows, distinct method IRIs, IRI lengths and key validity). The policy digest covers checked rows. Order, guest request formation and #rref("ZKVM-23") handle policy form.],
  [G3],[Require 1…4 credentials, Table~11 proof lengths and Table~9 capacities 4–14. Count quads by string lines.],
  [G4],[Each proof configuration meets #rref("ZKVM-9") with a row for its method.],
  [G5],[For each credential, compute m, d and e per suite from the quads, proof configuration and any tree salt.],
  [G6],[In hidden mode, each credential’s first 64 proof bytes form a valid suite signature on m under the row key and J lists no messages. In revealed mode, J lists the method IRI and m of each credential in C order.],
  [G7],[Enforce #rref("ZKVM-21"). For each proof configuration’s method IRI, the #cite("URL") parser with no base URL returns a URL without validation errors. Any port is in 0…65535. Compare and hash IRIs as written.],
  [G8],[Require distinct e values, distinct d values and C in ascending d order.],
  [G9],[J contains the #rref("ZKVM-22") commitment for C, the salt and guest request values, matching any commitment in that guest request.],
  [G10],[The dataset text of C meets `datasetBytes` and `datasetQuads`.],
  [G11],[R answers the query on the graph defined by the dataset text per #rref("ZKVM-6"), including the result and order the procedure selects.],
  [G12],[J contains version 5, the guest request digest (#rref("ZKVM-16")), the corresponding dataset word and a result member. For queries passing #rref("ZKVM-4"), compute f and r for R per #rref("ZKVM-7") case 1. Require both to pass result limits, r to be normal and the member to equal EncodeResult of r.],
)

== Verify <sec-zkvm-verify>

Verify Answer Presentation (#msec("sec-alg-verify")) calls `Verify(request, entry, x, proof)` on decoded bytes with Table~6 parameters and no verifier environment (#msec("sec-operations")). Failure raises `METHOD_PROOF_ERROR`.

+ Fail above 16777216 proof bytes before parsing.
+ Parse per #rref("ZKVM-13") or fail.
+ Check the statement or fail.
+ Obtain J per #rref("ZKVM-23") or fail.
+ Run the selected backend’s VerifyReceipt with the image ID from `entry.verificationKey` and the parsed receipt. Fail on error.
+ Fail if the returned journal differs from J in length or any byte.
+ Return `ok`.

#rid("ZKVM-25") V MUST use at step 5 the stored entry key that passed EstablishKey before the service sent the request.

= Security Considerations <sec-zkvm-security>

This section is non-normative. The exception is the trust declaration in @sec-zkvm-trust (Table~1, row 6). Assurance follows #mreq("VCQ-MTH-6").

== What the verifier has to trust <sec-zkvm-trust>

The verifier relies on the operator to establish #rref("ZKVM-24"), including decision order and #rref("ZKVM-7"). It trusts the compiler, receipt verifier, parameters and accepted control identifiers. The image ID identifies the approved guest. The pinned backend provides B1, B3 and B4. Groth16 also requires a correct succinct verification circuit and Table~6 setup. The receipt attests to the identified execution.

Assume SHA-256 collision resistance and issuer signature resistance to #dfn[forgery] (signing a new message validly without the signing key). The verifier relies on its service for the checks in @sec-zkvm-soundness, including its open-issuer decision. Privacy also requires B2 and the salt conditions of @sec-zkvm-pq.

An #dfn[accepted issuer] is the issuer of a resolved policy row under listed keys or, under open issuers, passes #mreq("VCQ-AUT-5") at Verify Answer Presentation step 14. The #dfn[issuer premise] is that each accepted issuer signs a graph and proof configuration only from a secured credential that Obtain Credential Graph admits under the suite profile, yielding an issuer record (#mreq("VCQ-ISS-1")). For open keys the premise applies only after that decision. Trust each accepted issuer for the content used.

#note[With honest parameters, knowing the combined Groth16 setup secret breaks soundness while the proof still hides the witness for fixed public inputs #cite("ZKSPARQL-SECURITY") (Groth16 setup).]

== Stated assumptions <sec-zkvm-assumptions>

#table(columns:(auto,1fr),
  [SA1],[Assume G1–G12 with the listed profile checks establish S1–S4 (#msec("sec-statement")). Assume distinct values of one type have distinct word encodings. Assume the result and binding properties in @sec-zkvm-statement and @sec-zkvm-binding. The #dfn[document premises] are that each passing graph and proof configuration has a JSON source meeting #mreq("VCQ-DOC-1"), using only protocol contexts and converting under the suite profile. No independent review or machine proof exists.],
  [SA2],[Assume resistance to forgery on new messages after chosen-message queries (EUF-CMA) for revealed suite 0 with verification permitted by #cite("VC-DI-EDDSA").],
  [SA3],[Assume honest evaluation succeeds on eligible, unrefused inputs and proof production yields a verifying receipt for approved guests within capacities, evaluation limits and #rref("ZKVM-37") bounds.],
  [SA4],[Assume random-function hiding (RF-SHA256) for commitments with independent secret high-entropy #rref("ZKVM-28") salt, including agreement only if the holder generated and protected it likewise. Assume it for revealed suite 1 quads with fresh unpredictable tree salt per credential.],
  [SA5],[Assume the service challenge store meets STORE (#msec("sec-premises")).],
  [SA6],[Assume B1 for 3.0.6 including recursion and the selected parameters for both backends classically and only succinct receipts against quantum adversaries. No property depends on quantum Groth16 knowledge soundness.],
  [SA7],[Assume B2 for one 3.0.6 Groth16 proof under the Table~6 setup against either adversary. We make no B2 assumption for succinct receipts. No analysis of the pinned version is known.],
  [SA8],[For #mreq("VCQ-STM-1"), a classical adversary without accepted issuer secrets obtains signatures on chosen credentials and submits a presentation for a stored request selecting this method. Before the run, fix bounds n on distinct accepted keys (listed row count or service decision bound for open issuers) and q on signatures obtained across those keys and all IRIs. Let E mean the service returns `verified` true without a witness w satisfying ℛ(x,w) (#msec("sec-statement")). Assume `Pr[E] ≤ ε_KS + ε_CR + n·ε_SIG`. The knowledge error `ε_KS` includes both layers for Groth16. For the adversary combined with the B1 extractor, `ε_CR` is the SHA-256 collision probability and `ε_SIG` bounds forgery per key given all accepted keys and at most q signatures.],
  [SA9],[Assume Groth16 VerifyReceipt requires the default 3.0.6 parameter digest in the inner receipt and metadata and the normal-end claim digest for the supplied image and journal. Evidence is source inspection without external review or testing.],
)

== Soundness and completeness <sec-zkvm-soundness>

Under @sec-zkvm-trust, SA1, SA6, SA8 and SA2 where applicable, classical service acceptance establishes S1–S4 within SA8's error bound #cite("ZKSPARQL-SECURITY") (Service soundness and reduction).

For listed keys, method and preceding service checks establish distinct admitted credentials and their commitment at Verify Answer Presentation step 13 (S1–S2, assumed, #mreq("VCQ-MTH-3"), #cite("ZKSPARQL-SECURITY"), S1 and S2).

For open issuers, S1 at step 13 depends on SA1's document premises and Accept still requires the step 14 issuer decision (#mreq("VCQ-AUT-5"), #cite("ZKSPARQL-SECURITY"), Open issuers and profile enforcement).

For admitted queries the verified answer covers the default graph and meets request limits (S3–S4, assumed, #cite("ZKSPARQL-SECURITY"), S3 and S4).

Under #mreq("VCQ-STM-2") an honest holder can obtain acceptance with a common approved program, a shared implementation of the combination with a mode the request lists, credentials passing Order, the fixed evaluation's unrefused G12 result, matching agreement if present and all execution, proof and presentation bounds met (assumed, SA3, #cite("ZKSPARQL-SECURITY"), Completeness).

S1 attributes matches only to some accepted issuer in the table, so verifiers needing one issuer can restrict `IssuerKeys` to it #cite("ZKSPARQL-SECURITY") (Issuer attribution).

== Binding, freshness and possession <sec-zkvm-binding>

Under B3, SA1 and SHA-256 collision resistance (CR-SHA256), an accepted receipt fixes every Table~12 field including the request configuration #cite("ZKSPARQL-SECURITY") (Statement and commitment binding).

Accept consumes the challenge once under STORE for freshness, with h associating the request (assumed, SA5, #msec("sec-sec-replay"), #cite("ZKSPARQL-SECURITY"), Replay and challenge storage).

Acceptance establishes no presenter identity (Table~1, row 15) #cite("ZKSPARQL-SECURITY") (Possession and reuse).

== Resource exhaustion <sec-zkvm-limits>

Per-input limits bound individual operations including at most one receipt check per Verify, leaving repeated requests to operator policy #cite("ZKSPARQL-SECURITY") (Work and exhaustion).

== Key and parameter handling <sec-zkvm-keys>

Both operators need trusted builds and approvals and can disable development mode in production builds where supported #cite("ZKSPARQL-SECURITY") (Program and parameter substitution).

== Cryptographic agility and lifetime <sec-zkvm-agility>

A replacement guest needs a new approval and entry, and operators should record verification time separately because receipts attest only to execution #cite("ZKSPARQL-SECURITY") (Build identity and lifetime).

== Security against classical and quantum adversaries <sec-zkvm-pq>

Table~13 uses SHA-256 and the Table~4 suite numbers. #msec("sec-adversaries") includes recording now for later quantum analysis. Holds marks a procedural consequence, Assumed a stated premise, Open a missing argument, Fails a known defeat and n/a an absent mode. Conditions are cumulative. Answer soundness requires B1, authenticity and binding in the same column. Open unlinkability gives no guarantee (@sec-zkvm-link). See #msec("sec-premises") for KS (B1), ZK (B2) and estimates and #cite("ZKSPARQL-SECURITY") for lettered reasons and assurance.

*Table 13. Security by configuration*

#[
#set text(size:8pt)
#table(columns:(2fr,1fr,1fr,1fr,1fr,1fr,1fr),inset:2pt,
  table.header([Succinct receipt],[0 classical],[0 quantum],[1 classical],[1 quantum],[2 classical],[2 quantum]),
  [B1 knowledge soundness],[Assumed (a)],[Assumed (b)],[Assumed (a)],[Assumed (b)],[Assumed (a)],[Assumed (b)],
  [B2 execution privacy],[Open (c)],[Open (c)],[Open (c)],[Open (c)],[Open (c)],[Open (c)],
  [Issuer authenticity],[Assumed (d)],[Fails (e)],[Assumed (d)],[Fails (e)],[Assumed (d)],[Fails (e)],
  [Revealed content hiding],[Fails (f)],[Fails (f)],[Assumed (g)],[Assumed (g)],[n/a (h)],[n/a (h)],
  [Statement and commitment binding],[Assumed (i)],[Assumed (j)],[Assumed (i)],[Assumed (j)],[Assumed (i)],[Assumed (j)],
  [Commitment hiding],[Assumed (k)],[Assumed (l)],[Assumed (k)],[Assumed (l)],[Assumed (k)],[Assumed (l)],
  [Hidden unlinkability with fresh salts],[Open (m)],[Open (m)],[Open (m)],[Open (m)],[Open (m)],[Open (m)],
  [Replay resistance],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],
  [Answer soundness S1–S4],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],
)

#table(columns:(2fr,1fr,1fr,1fr,1fr,1fr,1fr),inset:2pt,
  table.header([Groth16 receipt],[0 classical],[0 quantum],[1 classical],[1 quantum],[2 classical],[2 quantum]),
  [B1 knowledge soundness],[Assumed (q)],[Fails (r)],[Assumed (q)],[Fails (r)],[Assumed (q)],[Fails (r)],
  [B2 execution privacy],[Assumed (s)],[Assumed (t)],[Assumed (s)],[Assumed (t)],[Assumed (s)],[Assumed (t)],
  [Issuer authenticity],[Assumed (d)],[Fails (e)],[Assumed (d)],[Fails (e)],[Assumed (d)],[Fails (e)],
  [Revealed content hiding],[Fails (f)],[Fails (f)],[Assumed (g)],[Assumed (g)],[n/a (h)],[n/a (h)],
  [Statement and commitment binding],[Assumed (i)],[Assumed (j)],[Assumed (i)],[Assumed (j)],[Assumed (i)],[Assumed (j)],
  [Commitment hiding],[Assumed (k)],[Assumed (l)],[Assumed (k)],[Assumed (l)],[Assumed (k)],[Assumed (l)],
  [Hidden unlinkability with fresh salts],[Open (u)],[Open (u)],[Open (u)],[Open (u)],[Open (u)],[Open (u)],
  [Replay resistance],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],[Holds (n)],
  [Answer soundness S1–S4],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],
)
]

#table(columns:(auto,1fr,auto,1fr),
  [a,b],[SA6 succinct],[c],[Succinct privacy gap],
  [d],[EUF-CMA, SA2 for revealed suite 0],[e],[DL-Ed25519, DL-P256],
  [f],[Unsalted d],[g, h],[SA4 for g. Suite 2 lacks revealed mode.],
  [i,j],[SA1, B3, CR-SHA256],[k,l],[SA4, RF-SHA256],
  [m,u],[#mreq("VCQ-MTH-11")],[n],[SA5],
  [o],[SA1, SA6, SA8],[p],[Issuer authenticity fails.],
  [q],[SA6],[r],[DL-BN254],
  [s,t],[SA7, SA9],[],[],
)

DL-X denotes the discrete-logarithm assumption in group X.

Only succinct receipts have assumed quantum knowledge soundness and neither backend has a recursion analysis for this version #cite("ZKSPARQL-SECURITY") (Table 13 (a,b,q,r), receipt soundness).

Execution privacy remains open for succinct receipts and assumed for individual Groth16 receipts even against quantum observers #cite("ZKSPARQL-SECURITY") (Table 13 (c,s,t), execution privacy).

#mreq("VCQ-STM-1") is unmet for open issuers without a service bound on accepted keys and for every configuration against quantum adversaries #cite("ZKSPARQL-SECURITY") (Table 13 (d,e,o,p), issuer authenticity and soundness).

Statement and commitment binding depend on collision resistance, while commitment hiding requires the secret salt and random-function premise #cite("ZKSPARQL-SECURITY") (Table 13 (i,j,k,l,n), binding, hiding and replay).

= Privacy Considerations <sec-zkvm-privacy>

This section is non-normative.

== What the verifier learns <sec-zkvm-learns>

The verifier sees the result, commitment, signature mode and resolved policy. Revealed records expose credential count, indices, profiles, cryptosuites, method IRIs, messages and key sharing. Listed policy shows candidate rows and resolves revealed methods to issuer and key. Open records supply both directly.

Outside the statement the verifier sees revealed issuer signatures and the controllers stated by the holder for open issuers. In all modes it observes proof length, claim or digest, parameter digest, metadata, any succinct control identifier and whether and when an answer arrives. The holder service can mask errors (#mreq("VCQ-ALG-14")).

For suite 1, MRK-51 classifies MRK-34 groups 2 and 3. The suite uses c whole.

#table(columns:(auto,1fr,1fr),
  table.header([Value],[Hidden],[Revealed]),
  [m],[Private G5 computation],[Public `signedMessage` in journal],
  [Signature],[Private guest input],[Observed `signatureValue` checked by service],
  [Key],[Public candidates, private choice],[Public listed or open key. Policy digest covers both forms.],
  [c],[Private],[Private, bound to m by MRK-18],
  [Creation time],[Private in the proof configuration],[Private, bound through c to m],
  [Method],[Private choice],[Public beside m in journal],
)

Arrival time can reflect guest work even when recursion conceals execution length #cite("ZKSPARQL-SECURITY") (Timing and recursion).

== What stays hidden, and on what assumption <sec-zkvm-hiding>

Beyond the journal and observations, hidden mode conceals quads, signatures, credential count, selected rows and dataset salt only under B2 and SA4, with a sole candidate evident #cite("ZKSPARQL-SECURITY") (Hidden witness and query disclosure).

Knowing the dataset salt enables testing candidate commitments and, with revealed Merkle messages, testing proof configurations jointly without guessing quads #cite("ZKSPARQL-SECURITY") (Guess verification).

Revealed suite 0 enables direct tests of content guesses while suite 1 content hiding depends on SA4 #cite("ZKSPARQL-SECURITY") (Table 13 (f,g,h), revealed mode).

== Linkability <sec-zkvm-link>

Under #mreq("VCQ-MTH-11"), request-determined values (D) depend only on the request and selected entry and mode. Fresh values (F) are drawn anew per presentation with the stated distribution. All other values are recurring and can identify credentials or holders. Unlinkability requires every value beyond the result to be D or F (#msec("sec-priv-correlation")). The main specification classifies entry and mode selection.

#table(columns:(1fr,2fr),
  table.header([Carrier],[Classification across supported combinations unless qualified]),
  [Statement policy],[D],
  [Journal result in MP],[Result itself, potentially recurring],
  [Entry key, succinct claim or Groth16 claim digest],[Image ID D],
  [Journal version and dataset word],[D],
  [Journal guest request digest],[Listed D, open recurring (SA1)],
  [Journal commitment],[Agreed recurring, holder-chosen with fresh salt F under #rref("ZKVM-28") and SA4],
  [Succinct receipt],[The proof, outside members including the control identifier and MP length are recurring.],
  [Groth16 receipt],[Version, image and parameters are D. Other fields outside the proof are fixed given the version, image and journal (SA9). The journal follows its own rows. The claim digest is recurring when the journal varies beyond request-determined values. The proof and MP length are recurring.],
  [Revealed suites 0 and 1, either policy],[The record count, each `credentialIndex`, journal m and method IRI, signature, issuer and key from lookup or open record are recurring.],
  [Open record],[The holder-stated `controller` is recurring.],
  [Hidden],[Empty journal message list],
)

Every configuration is linkable beyond its result under #mreq("VCQ-MTH-11") even with hidden signatures and fresh salts (#cite("VC-DATA-MODEL-2.0") § 5.7, #cite("ZKSPARQL-SECURITY"), Table 13 (m,u), recurring observations).

Identifying results can correlate holders across verifiers and credentials regardless of salt or mode #cite("ZKSPARQL-SECURITY") (Result recurrence).

== The holder's choices <sec-zkvm-choices>

The holder chooses among offered entries and modes and, for holder-chosen input, among eligible credentials. These choices can disclose information. The guest fixes the result. Create step 11 shows the Evaluate result, explains @sec-zkvm-learns for the policy and mode and obtains approval or a covering rule (#mreq("VCQ-ALG-8"), #msec("sec-priv-consent")). Step 14 checks the actual presentation and withholds it if approval does not cover it.

== The prover and third parties <sec-zkvm-third>

A delegated prover reads graphs, proof configurations and salts in both modes and issuer signatures in hidden mode #cite("ZKSPARQL-SECURITY") (Delegation).

Results can expose other people named in credentials and revealed suite 0 can confirm guesses about them #cite("ZKSPARQL-SECURITY") (Third parties).

= Appendix A: Test vectors <sec-zkvm-vectors>

This section is non-normative.

The JSON vectors at #link("https://w3id.org/sparq/vcq/vectors/")[`https://w3id.org/sparq/vcq/vectors/`] are keyed by requirement. See `index.json` for set status and #cite("ZKSPARQL-IMPL") for plans and publication (#mreq("VCQ-MTH-7")). Each positive case covers SELECT, ASK and CONSTRUCT on both backends with SHA-256, approval data and operation inputs and outputs. Negative and guest approval cases group by operation.

#table(columns:(auto,1fr,auto,auto),
  table.header([Vector],[Suite],[Policy],[Mode]),
  [P1],[`eddsa-rdfc-2022`],[Listed],[Hidden],
  [P2],[`eddsa-rdfc-2022`],[Listed],[Revealed],
  [P3],[`eddsa-rdfc-2022`],[Open],[Revealed],
  [P4],[`ecdsa-rdfc-2019` P-256],[Listed],[Hidden],
  [P5],[`eddsa-sha256-merkle-2026`],[Listed],[Hidden],
  [P6],[`eddsa-sha256-merkle-2026`],[Listed],[Revealed],
  [P7],[`eddsa-sha256-merkle-2026`],[Open],[Revealed],
)

= Appendix B: Implementation status <sec-zkvm-status>

This section is non-normative.

#cite("ZKSPARQL-IMPL") records capabilities and code status for the Table~3 snapshot.

*Table 14. Entry points at `93c687c`*

#table(columns:(auto,1fr),
  [Low-level host],[`zk/sparql-evaluator/host`],
  [Protocol host],[`zk/sparql-evaluator/host/src/vcq_authenticated.rs`],
  [Answers adapter],[`proof-methods/answers`],
)

= Appendix C: Requirement index <sec-zkvm-req-index>

*Table 15. Normative requirements by class*

Each class in a row satisfies every requirement in that row. All identifiers remain active.

#table(columns:(auto,1fr),
  table.header([Class],[Requirements]),
  [E],[#rref("ZKVM-10"), #rref("ZKVM-11"), #rref("ZKVM-12")],
  [MP, P, V],[#rref("ZKVM-13")],
  [P],[#rref("ZKVM-1"), #rref("ZKVM-20"), #rref("ZKVM-27"), #rref("ZKVM-28"), #rref("ZKVM-37"), #rref("ZKVM-38")],
  [V],[#rref("ZKVM-25")],
  [G],[#rref("ZKVM-24")],
  [P, V],[#rref("ZKVM-2"), #rref("ZKVM-3"), #rref("ZKVM-4"), #rref("ZKVM-5"), #rref("ZKVM-23"), #rref("ZKVM-26"), #rref("ZKVM-31"), #rref("ZKVM-32"), #rref("ZKVM-34")],
  [P, G],[#rref("ZKVM-6"), #rref("ZKVM-7"), #rref("ZKVM-9"), #rref("ZKVM-18"), #rref("ZKVM-19"), #rref("ZKVM-21"), #rref("ZKVM-22"), #rref("ZKVM-29"), #rref("ZKVM-30"), #rref("ZKVM-35"), #rref("ZKVM-36")],
  [P, V, G],[#rref("ZKVM-8"), #rref("ZKVM-14"), #rref("ZKVM-15"), #rref("ZKVM-16"), #rref("ZKVM-17"), #rref("ZKVM-33")],
)

Under #rref("ZKVM-24"), G satisfies #rref("ZKVM-8") through G2. P and V check policy form. P runs Order and Prove. G discharges #rref("ZKVM-19") and #rref("ZKVM-21") through G4–G8 on guest input. Only P compares issuer records and tests policy form under those two requirements.

= Appendix D: Revision history <sec-zkvm-revisions>

This section is non-normative.

The first method draft dates to 14 December 2026. Decisions through 16 December 2026 predate the first approval and retain the v5 IRI and guest input version 5.

#table(columns:(1fr,1fr),
  [Admission, budgets and counting],[#rref("ZKVM-4"), Table~2, #rref("ZKVM-35"), #rref("ZKVM-26"), Table~8],
  [Types, hash, precedence],[#rref("ZKVM-36"), #rref("ZKVM-34"), Evaluate and Prove step 1],
  [Open issuers and assumptions],[G7, SA1–SA9],
  [Normal form, cycles, fixed evaluation],[#rref("ZKVM-32"), #rref("ZKVM-37"), #rref("ZKVM-7"), #rref("ZKVM-24")],
  [Attribution, correlation, vectors],[@sec-zkvm-soundness, @sec-zkvm-link, @sec-zkvm-vectors],
  [Review corrections],[#rref("ZKVM-21"), #rref("ZKVM-38")],
)

= References <sec-zkvm-refs>

== Normative references <sec-zkvm-refs-normative>

#references((
  ("FIPS180-4", [National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.180-4")[_Secure Hash Standard (SHS)_].
    FIPS Publication 180-4, August 2015.]),
  ("RDF-CANON", [W3C.
    #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[_RDF Dataset Canonicalization_].
    W3C Recommendation, 21 May 2024.]),
  ("RDF12-N-QUADS", [W3C.
    #link("https://www.w3.org/TR/rdf12-n-quads/")[_RDF 1.2 N-Quads_].
    RDF & SPARQL Working Group. Work in progress.]),
  ("RDF12-N-TRIPLES", [W3C.
    #link("https://www.w3.org/TR/rdf12-n-triples/")[_RDF 1.2 N-Triples_].
    RDF & SPARQL Working Group. Work in progress.]),
  ("RFC2119", [S. Bradner.
    #link("https://www.rfc-editor.org/rfc/rfc2119")[_Key words for use in RFCs to Indicate Requirement Levels_].
    IETF, BCP 14, RFC 2119, March 1997.]),
  ("RFC8174", [B. Leiba.
    #link("https://www.rfc-editor.org/rfc/rfc8174")[_Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words_].
    IETF, BCP 14, RFC 8174, May 2017.]),
  ("RFC8259", [T. Bray, ed.
    #link("https://www.rfc-editor.org/rfc/rfc8259")[_The JavaScript Object Notation (JSON) Data Interchange Format_].
    IETF, STD 90, RFC 8259, December 2017.]),
  ("RISC0-ZKVM", [RISC Zero.
    #link("https://github.com/risc0/risc0/tree/v3.0.6")[_RISC Zero zkVM_].
    Release v3.0.6, as distributed in `vendor/zk-sdk` of sparq revision `93c687c`.]),
  ("SERDE-JSON", [E. Tryzelaar and D. Tolnay.
    #link("https://docs.rs/serde_json/1.0.151/")[_serde\_json: a JSON serialization file format for Serde_].
    Rust crate, version 1.0.151, as locked with version 3.0.6 of the zkVM in
    `zk/sparql-evaluator/Cargo.lock` of sparq revision `93c687c`.]),
  ("SPARQL12-QUERY", [W3C.
    #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[_SPARQL 1.2 Query Language_].
    W3C Working Draft, 8 October 2026.]),
  ("URL", [WHATWG.
    #link("https://url.spec.whatwg.org/")[_URL Standard_].
    Living Standard.]),
  ("VC-DI-ECDSA", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[_Data Integrity ECDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.]),
  ("VC-DI-EDDSA", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[_Data Integrity EdDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.]),
  ("XMLSCHEMA11-2", [W3C.
    #link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[_W3C XML Schema Definition Language (XSD) 1.1 Part 2: Datatypes_].
    W3C Recommendation, 5 April 2012.]),
  ("XPATH-FUNCTIONS-31", [W3C.
    #link("https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/")[_XPath and XQuery Functions and Operators 3.1_].
    W3C Recommendation, 21 March 2017.]),
  ("ZK-MERKLE-CRYPTOSUITE", [sparq project.
    #link("../zk-merkle-cryptosuite/")[_Merkle-Root Cryptosuites for RDF Verifiable Credentials_].
    Unofficial Proposal Draft, 14 December 2026, revision of 16 December 2026. `zk-merkle-cryptosuite`.]),
  ("ZK-TERM-ENCODINGS", [sparq project.
    #link("../zk-term-encodings/")[_RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs_].
    Unofficial Proposal Draft, 16 December 2026. `zk-term-encodings`.]),
  ("ZKSPARQL-ANSWERS", [sparq project.
    #link("../zksparql-answers/")[_SPARQL Query Answers over Verifiable Credentials_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-answers`.]),
))

== Informative references <sec-zkvm-refs-informative>

This section is non-normative.

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("GROTH16", [J. Groth.
    #link("https://eprint.iacr.org/2016/260")[_On the Size of Pairing-Based Non-interactive Arguments_].
    EUROCRYPT 2016. IACR Cryptology ePrint Archive, report 2016/260.]),
  ("POSEIDON2", [L. Grassi, D. Khovratovich and M. Schofnegger.
    #link("https://eprint.iacr.org/2023/323")[_Poseidon2: A Faster Version of the Poseidon Hash Function_].
    AFRICACRYPT 2023. IACR Cryptology ePrint Archive, report 2023/323.]),
  ("RISC0-CEREMONY", [RISC Zero.
    #link("https://dev.risczero.com/api/3.0/trusted-setup-ceremony")[_Trusted Setup Security_].
    RISC Zero zkVM documentation, version 3.0.]),
  ("VC-DATA-MODEL-2.0", [W3C.
    #link("https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/")[_Verifiable Credentials Data Model v2.0_].
    W3C Recommendation, 15 May 2025.]),
  ("ZK-COLUMNAR-CREDENTIALS", [sparq project.
    #link("../zk-columnar-credentials/")[_Columnar Credentials for Zero-Knowledge Proofs over RDF_].
    Unofficial Proposal Draft, 16 December 2026. `zk-columnar-credentials`.]),
  ("ZK-SIGNATURE-ALGORITHMS", [sparq project.
    #link("../zk-signature-algorithms/")[_Poseidon2 Signature Algorithms for Verifiable Credentials_].
    Unofficial Proposal Draft, 16 December 2026. `zk-signature-algorithms`.]),
  ("ZKSPARQL-DISCLOSURE", [sparq project.
    #link("../zksparql-disclosure-methods/")[_Disclosure Proof Methods for SPARQL Query Answers_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-disclosure-methods`.]),
  ("ZKSPARQL-IMPL", [sparq project.
    #link("../zksparql-implementation-report/")[_Implementation Report for SPARQL Query Answers over Verifiable Credentials_].
    Unofficial Proposal Draft, 16 December 2026. `zksparql-implementation-report`.]),
  ("ZKSPARQL-TEE", [sparq project.
    #link("../zksparql-tee-method/")[_Trusted Execution Proof Method for SPARQL Query Answers_].
    Unofficial Proposal Draft, 14 December 2026. `zksparql-tee-method`.]),
))
