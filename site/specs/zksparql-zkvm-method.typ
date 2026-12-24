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

#let rid(id) = context {
  let label-text = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)))[#label-text]
  } else {
    text(size: 8pt, weight: "bold", fill: rgb("#555"))[#label-text]
  }
}

#let requirement(path, id) = context {
  if target() == "html" {
    let css-class = if path == "" { "req-ref" } else { "main-ref" }
    html.elem("a", attrs: (class: css-class, href: path + "#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let rref = requirement.with("")
#let mreq = requirement.with("../zksparql-answers/")
#let enc = requirement.with("../zk-term-encodings/")
#let sig = requirement.with("../zk-signature-algorithms/")
#let mrk = requirement.with("../zk-merkle-cryptosuite/")

#let section-ref(path, name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: path + "#" + name))[#raw(name)]
  } else {
    if path == "../zksparql-answers/" { [#cite("ZKSPARQL-ANSWERS") ] }
    raw("<" + name + ">")
  }
}
#let msec = section-ref.with("../zksparql-answers/")
#let esec = section-ref.with("../zk-term-encodings/")
#let ssec = section-ref.with("../zk-signature-algorithms/")
#let mrksec = section-ref.with("../zk-merkle-cryptosuite/")
#let analysis = section-ref.with("../zksparql-security/")

#let hcite(key) = context {
  if target() == "html" { cite(key) }
}

#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  The method `urn:sparq:vcq:method:risc0-authenticated-rdf:v5` #cite("ZKSPARQL-ANSWERS") proves exact SELECT, ASK and CONSTRUCT answers for its registered suites. A fixed program in a zero-knowledge virtual machine (zkVM) recomputes issuer messages from the holder's credentials, builds the dataset and evaluates the verifier's query. The verifier receives the result, credential commitment and proof. Revealed mode adds each signed message and issuer signature for service verification. The entry selects the receipt kind, in-proof hash and a suite from Table~4.
]

#sotd()

This unaudited research prototype uses RISC Zero zkVM 3.0.6 #cite("RISC0-ZKVM"). Table~3 compares the draft with seven suites in sparq `4b18f3d58`. Guest differences still preclude approval. #cite("ZKSPARQL-IMPL") records implementation gaps and publication of @sec-zkvm-vectors.

= Introduction <sec-zkvm-intro>

This section is non-normative.

Subject to @sec-zkvm-trust, the method supports RDF-signing issuers and queries with aggregates, paths, subqueries or ordering. A zkVM applies a proof system (a prover and a checker) to program execution. Its goal is to verify published output while keeping the remaining execution private. The program takes request values the verifier knows, private credential data and a dataset salt.

== Terminology <sec-zkvm-terms>

The main specification #hcite("ZKSPARQL-ANSWERS") #msec("sec-terminology") supplies terms and the prefixes `cred:`, `sec:`, `vcq:`, `rdf:` and `xsd:`. It defines public inputs (#msec("sec-binding")), in-proof hash and effective in-proof hash (#msec("sec-in-proof-hash")) and collision resistance (#msec("sec-premises")).
`dcterms:` denotes `http://purl.org/dc/terms/` and `t:` denotes `urn:sparq:result-table:v3:`.
#cite("ZK-MERKLE-CRYPTOSUITE") (MRK) defines leaf, Merkle root and tree salt.
#cite("ZK-TERM-ENCODINGS") (ENC) defines comparison key and key profile.
#cite("RDF-CANON") defines canonical N-Quads and the canonicalization algorithm RDFC-1.0. The registered RDFC suites are suites 0 and 2 in Table~4. Suite 1 is the Merkle suite.

P, V and G denote the classes in @sec-zkvm-conformance. Verify denotes the method operation. The holder service and verifier service correspond to H and V respectively in the main specification.

A #dfn[word] is an unsigned 32-bit integer. `u32le` encodes a word in four little-endian bytes. `u64le` encodes an unsigned 64-bit integer in eight little-endian bytes. Strings use UTF-8. ∥ concatenates bytes. `tag(s)` appends a zero byte to the ASCII string s. `frame(b)` is `u64le(byteLength(b)) ∥ b`.

A #dfn[guest program] (guest) runs on the RISC Zero 3.0.6 zkVM processor. Its #dfn[guest program file] contains the compiled, loadable bytes. The artifact digest locates the approved file. The zkVM derives an eight-word #dfn[image ID] from it. The guest reads a word sequence (the #dfn[guest input]) and publishes bytes (the #dfn[journal]). Both parties compute the #dfn[expected journal] J (#rref("ZKVM-23")).

A #dfn[claim] contains the image ID, exit status and SHA-256 digest of the journal. A #dfn[receipt] contains an inner receipt (a proof with the claim or its digest), the journal and unprotected metadata. Its public inputs are the verifier-supplied image ID and journal. Verification establishes that this image exited normally with code 0 and published those bytes. Development mode substitutes a placeholder inner receipt.

A #dfn[succinct receipt] contains one execution proof obtained by recursively verifying proofs of parts. The control identifier names the final combining program. A #dfn[Groth16 receipt] proves succinct verification #cite("GROTH16") using pairings (maps from two groups to a third preserving scalar multiplication in either argument). Setup generates public parameters with temporary secrets. The receipt verifier holds parameters, accepted combining program identifiers and, for Groth16, the setup verification key. #dfn[Soundness] means accepted statements are true up to a stated error probability.

Each row of Table~4 defines a #dfn[credential suite]. Each row of Table~6 defines a #dfn[backend]. H denotes the entry’s effective in-proof hash. Its 32-byte output is an #dfn[in-proof digest]. The #dfn[configuration] comprises the entry suite, entry backend and entry H after applying `parameters` defaults. An #dfn[approved guest] is a guest program file accepted as implementing #rref("ZKVM-24"), with its artifact digest, image ID and sole H.

The #dfn[proof configuration] is the RDF dataset the suite derives from the issuer proof without its proof value and with the credential’s `@context`. The #dfn[configuration hash] c is SHA-256 of its canonical N-Quads #cite("FIPS180-4"). The 32-byte #dfn[document hash] d determines credential order. The 32-byte #dfn[identity value] e detects repeats. A credential record holds the graph, proof configuration and proof bytes. The #dfn[authorization table] is the set of issuer rows accepted for one presentation. Each row gives an issuer IRI, verification method IRI and public key. The #dfn[row of a credential] matches the verification method in its proof configuration.

#dfn[Capacities] are guest maxima fixed across requests (Table~9). The #dfn[evaluation limits] are the eight request bounds in Table~8, grouped into dataset, result and work limits. A #dfn[limit failure] reports an exceeded Table~8 bound. The #dfn[dataset text] supplies the triples for evaluation (@sec-zkvm-dataset). The #dfn[guest request] is the request record G reads (Table~10). It includes a 32-byte nonce derived from the request digest. #rref("ZKVM-15") and #rref("ZKVM-16") define the policy and guest request digests.

The #dfn[result member] encodes the journal answer. A SELECT tuple represents one solution with one optional string per variable. A #dfn[cell] is the string for a bound variable. The #dfn[result table] is an RDF graph recording which bindings share a blank node. For a fixed request and entry, canonical bytes (@sec-zkvm-statement) have #dfn[normal form] exactly when the #dfn[round trip] (EncodeResult, then DecodeResult) succeeds and returns identical bytes.

== Conformance <sec-zkvm-conformance>

The abstract, status, marked sections, examples and notes are informative. The introduction marker ends before @sec-zkvm-terms. All other text is normative, including Terminology, Conformance, @sec-zkvm-trust and @sec-zkvm-req-index. Only uppercase MUST carries BCP~14 force #cite("RFC2119") #cite("RFC8174"). Each requirement contains that keyword and begins with its bracketed identifier `ZKVM-<n>`.

A product conforms in a class if it meets every requirement Table~15 assigns to that class for the method IRI, entry, statement and proof representation (#mreq("VCQ-MTH-9")).

#table(columns:(auto,1fr),
  table.header([Class],[Definition]),
  [E],[E is a proof method entry in the request.],
  [MP],[MP comprises the method proof bytes for which Verify returns `ok` given the request, entry and statement.],
  [G],[G is a guest program file.],
  [P (prover)],[P implements Order, GraphName, Commit, Evaluate and Prove.],
  [V (verifier component)],[V implements DecodeTrustList and Verify.],
  [P and V],[Both also implement Supports, EstablishKey, ResultKind, EncodeResult and DecodeResult.],
)

#rid("ZKVM-1") For each Prove input, P MUST produce a conforming MP for that request, entry and statement or the specified refusal or failure.

#rid("ZKVM-2") For each input to an operation of its class, a product MUST return an output the algorithm permits for that input.

A #dfn[combination] comprises a configuration, an issuer policy form, a signature mode the suite permits for that form (Table~4) and a query form.

#rid("ZKVM-3") P and V MUST each implement at least one combination with listed keys and hidden signatures. Supports MUST fail unless the product implements a combination matching the entry configuration, the request’s policy and query forms and a listed mode.

Each conformance vector names an operation, a combination and approval data (#rref("ZKVM-26"), #rref("ZKVM-35")). Guest vectors test G. Main specification vectors test the method operations they call. For supported combinations and approvals, products match the stated outputs for their class, subject to the Prove rule below. Refusals and failures match exactly.

ResultKind fails for each unsupported listed mode. If other checks pass, Supports succeeds when any listed mode passes #rref("ZKVM-3") and fails at step 3 otherwise.

For positive Prove vectors, P reproduces all intermediate values including the expected journal. Verify accepts the generated proof across implementations of that combination with the vector inputs and approvals. The recorded receipt and `proofValue` illustrate Prove and are fixed Verify inputs.

= Data Model <sec-zkvm-data>

== Declaration <sec-zkvm-declaration>

*Table 1. Method declaration (#mreq("VCQ-MTH-5"))*

Brackets give the main specification’s item numbers. A dash marks a supplementary row.

#table(columns:(auto,1fr,3fr),
  table.header([Row],[Item],[Value]),
  [#decl("1")],[IRI \[1\]],[`urn:sparq:vcq:method:risc0-authenticated-rdf:v5`],
  [#decl("2")],[Proof \[1\]],[The backend selects the receipt kind.],
  [#decl("3")],[Verifiers \[2\]],[The holder produces MP alone. Anyone with the request, statement and MP can verify.],
  [#decl("4")],[Queries \[3\]],[SPARQL 1.2 SELECT, ASK and CONSTRUCT, default graph, simple entailment (@sec-zkvm-queries)],
  [#decl("5")],[Result kind \[4\]],[Exact answer (#rref("ZKVM-5"))],
  [#decl("6")],[Trust \[5\]],[@sec-zkvm-trust and @sec-zkvm-pq],
  [#decl("7")],[Disclosures \[6\]],[Only the query answer conveys credential claims. See @sec-zkvm-learns and @sec-zkvm-link.],
  [#decl("8a")],[Compatibility \[7\]],[The guest reads RDF quads (Table~3). The holder service runs all of Obtain Credential Graph (#mreq("VCQ-ISS-1")). Verify Proof and Convert Payload both use the #msec("sec-issuance-model") loader for RDF conversion. It allows only the two protocol contexts with #mreq("VCQ-DOC-3") digests, including `https://www.w3.org/ns/credentials/v2` (#msec("sec-vocab-defs")). Obtain Credential Graph raises `CREDENTIAL_NOT_ADMITTED_ERROR` on the first attempt to load another context, including through a credential’s or node’s `@context`, a scoped context or `@import`.],
  [#decl("8b")],[Dataset \[8\]],[Whole credentials in ascending d order with distinct e and d (#rref("ZKVM-19"), #rref("ZKVM-20"))],
  [#decl("8c")],[Issuer policy and modes \[7\]],[Tables 4–5. Revealed mode uses records (#mreq("VCQ-MOD-2")).],
  [#decl("8d")],[Checks and trust lists \[9\]],[Supports step 1 rejects every credential check, including status. Step 4 rejects trust-list references.],
  [#decl("8e")],[Limits and capacities \[10\]],[Table~8 gives evaluation limits. Table~9 fixes additional request limits for this version.],
  [#decl("9")],[Entry \[10\]],[`verificationKey` encodes the image ID (#rref("ZKVM-10"), @sec-zkvm-key). Table~7 defines `parameters`.],
  [#decl("10")],[Permitted choices \[11\]],[Use the G12 round trip on the form preserving the guest’s tie order (#rref("ZKVM-6"), #rref("ZKVM-32")).],
  [#decl("11")],[Public inputs and binding \[12\]],[Image ID and journal (Tables 10, 12)],
  [#decl("12")],[Commitment \[13\]],[@sec-zkvm-commit],
  [#decl("13")],[`proofValue` \[14\]],[Encode up to 16777216 bytes of #rref("ZKVM-13") JSON in at most 22369623 characters per #mreq("VCQ-DOC-8").],
  [#decl("14")],[Issuance link \[7\]],[@sec-zkvm-dataset],
  [#decl("15")],[Possession \[15\]],[@sec-zkvm-binding],
  [#decl("16")],[Entry points \[—\]],[Evaluate, Prove, Verify (Table~14)],
  [#decl("17")],[Soundness, completeness and binding \[16\]],[@sec-zkvm-soundness and @sec-zkvm-binding],
  [#decl("18")],[Before expensive work \[17\]],[Tables 8–9, row 13 and @sec-zkvm-limits],
  [],[Test vectors \[—\]],[@sec-zkvm-vectors],
)

== Supported queries and results <sec-zkvm-queries>

#rid("ZKVM-4") P and V MUST admit only SPARQL 1.2 SELECT, ASK or CONSTRUCT #cite("SPARQL12-QUERY") over the method dataset within 8192 UTF-8 bytes. They MUST reject dataset clauses, constructs outside Table~2 (including `GRAPH`) and algebra exceeding 1024 nodes.

Test bytes, dataset clauses, `GRAPH`, templates and paths as written. For all other tests, form one unoptimized translation tree (#cite("SPARQL12-QUERY") § 18.3). Normalize it per Definition 5 (#msec("sec-answers")). ToList and ToMultiSet contribute no node, visit or level. They inherit their operand’s certainly bound variables and static emptiness (defined below).

Traverse the tree once from the root. Toward the 1024-node limit, count one node for each pattern operator (one per basic graph pattern regardless of size), expression and subexpression (including constants, variables, aggregate operands and order conditions), path and subpath (including IRIs and negated sets). Add one per `EXISTS` or `NOT EXISTS`. Count grouping with aggregates once and combined limit and offset once. Omit aggregates themselves, templates and `VALUES` rows.

Compute the #dfn[certainly bound variables] by pattern. Replace the set with ∅ for a #dfn[statically empty] pattern. A pattern is statically empty (“empty”) exactly when the last column’s condition holds.

#table(columns:(1.1fr,1fr,1fr),
  table.header([Pattern],[Certainly bound variables],[Static emptiness]),
  [Basic graph pattern or path],[Its variables],[Never],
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
  [Patterns],[Basic graph patterns (BGPs, ≤64 triple patterns each), group, join, `OPTIONAL` including filter, `UNION`, `MINUS`, `FILTER`, `BIND`, `VALUES` (≤64 variables, ≤4096 rows), subqueries],
  [Paths],[IRI, negated property set, inverse, alternative, sequence, `*`, `+`, `?`. Each match of each sequence member or repetition operand (including `?`) takes at least one step.],
  [Expressions],[Logical, comparison, arithmetic, `sameTerm`, `IN`, `NOT IN`, `IF`, `COALESCE`, `BOUND` and SPARQL 1.2 built-ins except `NOW`, `RAND`, `UUID`, `STRUUID`, `BNODE`, `TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`, `isTRIPLE`, `LANGDIR`, `hasLANG`, `hasLANGDIR`, `STRLANGDIR`],
  [Casts],[`xsd:integer`, `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:string`, `xsd:boolean`, `xsd:dateTime`],
  [`EXISTS`, `NOT EXISTS`],[Nesting is limited to one level. The body contains only BGPs, joins, `UNION`, `FILTER` and `MINUS`. Each inner `BOUND` names a variable outside scope at the existence test.],
  [Grouping],[`GROUP BY` and built-in aggregates. Unless the grouped pattern is statically empty, each aggregate except `COUNT` takes as its operand a constant or a variable certainly bound by that pattern. For a grouping with any such aggregate, visit the grouped pattern. At each visited operator, visit exactly the operands used to derive its set. Allow ≤1024 operators, ≤128 levels below the pattern and ≤64 variables per set before emptiness replacement.],
  [Modifiers],[Projection (≤64 variables), `DISTINCT`, `REDUCED`, `ORDER BY`, `LIMIT`, `OFFSET`],
  [Terms],[IRIs, blank nodes and literals. Only literals without a base direction may carry language tags.],
)

#rid("ZKVM-36") P and G MUST use exactly the recognized datatypes and operator rules of #mreq("VCQ-ANS-7") (#msec("sec-answers")). `sameTerm` returns true for two `"NaN"^^xsd:double` operands.

Integer and decimal division return exact `xsd:decimal` through 18 fractional digits, otherwise rounded half up to 18 #cite("XPATH-FUNCTIONS-31"). The #dfn[unscaled integer] of a decimal v is $v dot 10^s$ for the least nonnegative integer s that makes the product integral. For quotients use the rounded value. #rref("ZKVM-7") cases 3, 4 and 9 govern other finite overflow. XPath governs infinite operands.

#rid("ZKVM-5") For a Table~4 suite, `ResultKind(request, entry, mode)` MUST return _exact answer_ if the product implements the entry configuration with the request’s policy form, query form and supplied mode. Otherwise it MUST return an error. Check Result (#msec("sec-alg-result")) maps this error to `SIGNATURE_MODE_ERROR`.

#rid("ZKVM-6") The answer MUST follow #msec("sec-answers") on the input dataset. Among #mreq("VCQ-ANS-4") choices (including `SAMPLE` and `LIMIT` without `ORDER BY`), P MUST use the result of the entry’s approved guest on the input Evaluate forms from the request, entry, mode, ordered credentials C and salt. P MUST present the G12 canonical form (@sec-zkvm-relation). Ordered SELECT results MUST follow a canonical row order (#msec("sec-canonical-result")).

SELECT is ordered exactly when its algebra root reaches `ORDER BY` through nothing but at most one projection and any number of `DISTINCT`, `REDUCED`, `LIMIT`, `OFFSET` or `BIND` operators. Otherwise only solutions and multiplicities matter.

An `xsd:date` starts at the `xsd:dateTime` for local midnight (`00:00:00`), with zone `Z` by default. `ORDER BY` follows the value and tie-breaking rules of #msec("sec-canonical-result").

Numeric comparisons use #cite("SPARQL12-QUERY") § 17.3 promotion and XPath arithmetic for the promoted type. For example, `9007199254740993 = 9007199254740992e0` is true after promotion to double, yet the latter sorts first in ascending order. Comparison alone, including sorting, never triggers #rref("ZKVM-7") cases 3 and 4.

#rid("ZKVM-7") For an admitted query and otherwise valid inputs, G MUST end abnormally exactly when its fixed evaluation meets a procedure case below (#mreq("VCQ-ANS-4"), #mreq("VCQ-ANS-6")). In that case P MUST refuse the whole result and Evaluate MUST raise `RESULT_NOT_PROVABLE_ERROR`. Evaluate tests case 2 on credentials at step 8 of Create Answer Presentation (Create, #msec("sec-alg-create"), #mreq("VCQ-STM-2")).

+ Let f be the canonical bytes preserving solution order on canonical row ties. If its round trip succeeds, let r be the returned bytes. Case 1 applies on a limit failure in the trip or in testing the result limits on either form (@sec-zkvm-statement).
+ `EXISTS` or `NOT EXISTS` occurs and any credential graph contains a blank node.
+ Integer arithmetic, a cast or an aggregate requires an integer operand, intermediate or result outside the range $-2^63$ through $2^63 - 1$.
+ Decimal arithmetic, a cast or an aggregate requires an operand, intermediate or result whose unscaled integer falls outside the range $-2^127$ through $2^127 - 1$, or a `SUBSTR` numeric argument falls outside that range.
+ A date or time requires a year outside 1…1000000000.
+ `=`, `!=`, `<`, `>`, `<=` or `>=` (including `IN` and `NOT IN`) compares two `xsd:date` values, exactly one zoned, starting at most 14 hours apart. Sorting alone does not trigger this case.
+ Evaluation exceeds a work budget of #rref("ZKVM-35").
+ The CONSTRUCT result has no triples, which `resultGraph` cannot carry (Create step 8).
+ Arithmetic including aggregation on finite `xsd:float` or `xsd:double` operands overflows the result type (#cite("XPATH-FUNCTIONS-31") § 4.2).

#rid("ZKVM-35") P and G MUST decide case 7 using exactly the evaluation budgets declared in the approved guest’s publication (#rref("ZKVM-26")). The declaration MUST name each budget, the resource counted, the counting rule and the bound.

== Credential suites, issuer policy and signature modes <sec-zkvm-suites>

Table~3 follows #mreq("VCQ-MTH-8"), #msec("sec-profile-registry") and MRK. Tables 3–4 pair policy (L listed keys, O open issuers) with mode (H hidden, R revealed). The first four columns of Table~3 describe the draft. The other columns are informative at `4b18f3d58`. Low denotes the low-level host, Protocol the protocol host and Adapter the runner-backed Answers adapter (Table~14). Read paired entries and modes in order. Dashes mean none. The last column refers to the gap descriptions below.

ECDSA means Elliptic Curve Digital Signature Algorithm #cite("VC-DI-ECDSA"). JCS means JSON Canonicalization Scheme. The envelope formats use JSON Web Signature (JWS) or CBOR Object Signing and Encryption (COSE), where CBOR means Concise Binary Object Representation. Under #msec("sec-key-conversion"), `EdDSA` uses Ed25519, `ES256` uses ECDSA with P-256 and SHA-256, and `ES384` uses ECDSA with P-384 and SHA-384.

#note[Native tests run outside the zkVM. Executor tests run compiled guests through journal publication #cite("ZKSPARQL-IMPL"). The #link("../zksparql-disclosure-methods/#sec-disc-vectors")[P-256 commitment comparison] uses full disclosure and native development replay (`ZkVm::development()`) #cite("ZKSPARQL-DISCLOSURE").

For `ecdsa-sd-2023` and baseline `bbs-2023`, private evaluation checks the issuer’s original proof (the base proof, #mreq("VCQ-ISS-1")). Native development replay verifies derived views. Under #msec("sec-modes"), BBS proofs of knowledge give hidden mode and direct signature checks for the other suites give revealed mode. Table~3 lists the private paths separately from the `vcq:DataIntegritySd` profile for derived views.]

*Table 3. Compatibility and missing constructions*

#[
#set text(size:8pt)
#table(columns:(2.7fr,auto,auto,auto,auto,auto,1.2fr,auto,auto),inset:2pt,
  table.header([Profile and identifier],[Specified],[Policy],[Mode],[Entry point],[In sparq],[Tests],[Vector],[Gap]),
  [`vcq:DataIntegrityRdfc` `eddsa-rdfc-2022`],[Yes],[L \ O],[H, R \ R],[Low \ Protocol \ Adapter],[LH LR OR \ LH \ LH],[Native, executor],[—],[—],
  [`vcq:DataIntegrityRdfc` `ecdsa-rdfc-2019` P-256],[Yes],[L],[H],[Low \ Adapter],[LH LR OR \ LH],[Native, executor, native development replay],[—],[—],
  [Local RDFC `mldsa44-rdfc-2024`],[—],[—],[—],[Low \ Protocol \ Adapter],[LH LR OR \ LH \ LH],[Native, executor],[—],[L1],
  [`vcq:DataIntegrityRdfc` `ecdsa-rdfc-2019` P-384],[—],[—],[—],[—],[—],[—],[—],[A],
  [`vcq:DataIntegrityJcs` `eddsa-jcs-2022`],[—],[—],[—],[—],[—],[—],[—],[B],
  [`vcq:DataIntegritySd` derived `ecdsa-sd-2023`],[—],[—],[—],[—],[—],[—],[—],[C],
  [`vcq:DataIntegritySd` derived `bbs-2023` baseline],[—],[—],[—],[—],[—],[—],[—],[C],
  [Local `ecdsa-sd-2023` base proof],[—],[—],[—],[Low \ Adapter],[LH \ LH],[Native, executor],[—],[L2],
  [Local `bbs-2023` baseline base proof],[—],[—],[—],[Low \ Adapter],[LH \ LH],[Native, executor],[—],[L3],
  [`vcq:JoseCose` `EdDSA`],[—],[—],[—],[—],[—],[—],[—],[D],
  [`vcq:JoseCose` `ES256`],[—],[—],[—],[—],[—],[—],[—],[D],
  [`vcq:JoseCose` `ES384`],[—],[—],[—],[—],[—],[—],[—],[D],
  [Local `vc+jwt` `ES256`],[—],[—],[—],[Low \ Adapter],[LH \ LH],[Native, executor],[—],[L4],
  [`vcq:MerkleRoot` `eddsa-sha256-merkle-2026`],[Yes],[L \ O],[H, R \ R],[Low \ Adapter],[LH LR OR \ LH],[Native],[—],[—],
  [`vcq:MerkleRoot` `eddsa-sha256-merkle-salted-2026`],[—],[—],[—],[—],[—],[—],[—],[E],
  [`vcq:MerkleRoot` `schnorr-poseidon2-merkle-2026`],[—],[—],[—],[—],[—],[—],[—],[F],
  [`vcq:MerkleRoot` `lms-poseidon2-merkle-2026`],[—],[—],[—],[—],[—],[—],[—],[G],
  [`vcq:MerkleRoot` `mldsa44-sha256-merkle-2026`],[—],[—],[—],[—],[—],[—],[—],[H],
  [`vcq:MerkleRoot` `schnorr-poseidon2-merkle-pos-2026`],[—],[—],[—],[—],[—],[—],[—],[I],
  [`vcq:Columns` `schnorr-poseidon2-columns-v3`, `mldsa44-registry-columns-v1`],[—],[—],[—],[—],[—],[—],[—],[J],
  [`vcq:VcSdJwt` reserved],[—],[—],[—],[—],[—],[—],[—],[K],
  [`vcq:SdJwtVc` reserved],[—],[—],[—],[—],[—],[—],[—],[K],
)
]

The draft accepts whole credentials and returns exact answers (#rref("ZKVM-5")). The #context link(if target() == "html" { "#sec-zkvm-suite-registry" } else { <sec-zkvm-suite-registry> })[Table~4 registration rules] apply to each proposed suite. Extending the guest relation (#rref("ZKVM-24")) to new proof formats or contained results would require a new method IRI.

#table(columns:(auto,1fr),
  table.header([Gap],[Draft coverage and local extensions]),
  [L1],[Local ML-DSA-44 RDFC gives exact answers. It needs a whole-credential issuance profile, a Table~4 row and a Table~11 encoding for its 2420-byte hidden signature. The guest would check the proof length (G3) and verify the ML-DSA-44 signature (G6).],
  [L2, L3],[Local ECDSA selective disclosure (ECDSA SD, L2) has evidence for contained positive ASK answered `true`. Baseline BBS (L3) gives exact answers. Each needs an issuance profile for its base proof, a Table~4 row defining coverage and identity, a bounded variable-length proof encoding in Table~11 and guest checks of that length and the suite’s base proof (G3 and G6). L2 also needs a contained-result rule.],
  [L4],[The local compact `vc+jwt` path verifies the ES256 signature over the original JWS signing input and converts the JSON-LD payload with a fixed context. It gives exact answers. Gap D applies to registration.],
  [A],[P-384 needs a distinct suite name and guest verification of ECDSA P-384 with SHA-384.],
  [B],[The issuer signs two JCS hashes. The guest would parse the JSON and convert it to RDF with fixed contexts.],
  [C],[Both suites need Table~4 rows for view inputs, derived-proof encodings and guest verification of each derived proof under #msec("sec-profile-sd"). The guest would evaluate the verified quads under a contained-result relation (#mreq("VCQ-ANS-2"), #mreq("VCQ-ANS-3")).],
  [D],[The registered guest reads RDF quads. Each algorithm needs separate Table~4 registrations for `application/vc+jwt` and `application/vc+cose` defining the key, input encoding, signature and identity rules. The guest would verify the JWS signing input or COSE signature structure, parse the authenticated JSON payload and convert it to RDF under fixed contexts (#msec("sec-profile-jose")).],
  [E],[The guest would rebuild leaves with HMAC-SHA-256 salts derived from the tree salt (#mrk("MRK-16")).],
  [F],[The guest needs Poseidon2 hashing and Schnorr verification over Baby Jubjub (#sig("SIG-1"), #cite("ZK-SIGNATURE-ALGORITHMS")).],
  [G],[The guest needs Poseidon2 hashing and verification of stateful signatures over Poseidon2 (#ssec("sec-sig-hbs")).],
  [H],[The guest needs the original SHA-256 leaves and root, the base key profile with #cite("XMLSCHEMA11-2") timezones and ML-DSA-44 verification. The #enc("ENC-4") legacy reading can change leaves (#esec("sec-enc-vec-keys"), first contrasting date-time).],
  [I],[The guest would compute indexed Poseidon2 hashes, verify Schnorr over Baby Jubjub (#sig("SIG-1")), rebuild both roots from all credential quads and check #mrk("MRK-53") (#mrksec("sec-mrk-index")).],
  [J],[A column suite would derive projection and page roots from the whole credential, recompute the #link("../zk-columnar-credentials/#req-col-16")[COL-16] message and verify it with the #link("../zk-columnar-credentials/#req-col-17")[COL-17] challenge under #link("../zk-columnar-credentials/#req-col-24")[COL-24] #cite("ZK-COLUMNAR-CREDENTIALS") or, for `mldsa44-registry-columns-v1`, verify the ML-DSA-44 signature and the registry path under #link("../zksparql-exact-pq-method/#req-pqx-8")[PQX-8].],
  [K],[Both reservations need a main specification profile converting authenticated claims to a credential graph.],
)

=== Credential suites <sec-zkvm-suite-registry>

Every credential in a presentation uses the suite selected by the entry (#rref("ZKVM-19"), #rref("ZKVM-24")). Registration specifies the suite name (the proof cryptosuite in Table~4), issuance profile, key type, key bytes, validity rules, signature rule, quad order and labels, proof bytes by mode, policy digest string and guest request number. It defines the signed message m, d and e from the graph and proof configuration, with the tree salt where applicable.

*Table 4. Registered suites (#rref("ZKVM-8"), #rref("ZKVM-19"), #rref("ZKVM-24"))*

Key bytes follow the two-byte Multikey header (#msec("sec-key-conversion")). In revealed mode, the service runs Check Revealed Signature Records (#msec("sec-alg-records")). The last column is informative and gives the low-level host modes.

#[
#set text(size:8pt)
#table(columns:(auto,1.4fr,1.4fr,1fr,1fr,auto,auto),inset:3pt,
  table.header([No.],[Name],[Profile],[Key bytes],[Hidden signature rule],[Registered],[Low]),
  [0],[`eddsa-rdfc-2022`],[`vcq:DataIntegrityRdfc`],[Ed25519 32],[#rref("ZKVM-29")],[LH LR OR],[LH LR OR],
  [1],[`eddsa-sha256-merkle-2026`],[`vcq:MerkleRoot`],[Ed25519 32],[#rref("ZKVM-29")],[LH LR OR],[LH LR OR],
  [2],[`ecdsa-rdfc-2019`],[`vcq:DataIntegrityRdfc`],[Compressed P-256 point 33],[#enc("ENC-14")],[LH],[LH LR OR],
)
]

*Suites 0 and 2.* Set d and e to SHA-256 of canonical graph N-Quads. The 64-byte `signedMessage` m is c ∥ d (#msec("sec-profile-rdfc") step 4, #cite("VC-DI-EDDSA") #cite("VC-DI-ECDSA")).

*Suite 1.* Compute the root from ordered quad hashes (#mrk("MRK-15"), #mrk("MRK-17")). Both d and m equal the 32-byte #mrk("MRK-18") signed message computed over the member name, tree salt, quad count, root and c. Set e to H(four-byte big-endian quad count ∥ root). G derives literal values from lexical form, datatype and any language tag (#enc("ENC-5")). Use comparison keys with the member profile's legacy timezone reading (#enc("ENC-4")) only to rebuild leaves. All literals supplied outside leaves, including constants and computed values, use the base key profile with #cite("XMLSCHEMA11-2") timezones. Suite 1 uses the checked configuration of #mrk("MRK-52"). G4 applies #rref("ZKVM-9"), including #mrk("MRK-29") and #mrk("MRK-30"), to the configuration hashed to c (#mrk("MRK-50") step 2).

A revision can add a suite or backend with its interface to Table~4 or 6 respectively under the existing method IRI. Changing a registered row, any encoding or algorithm of this specification or #rref("ZKVM-24") requires a new method IRI (#mreq("VCQ-MTH-1")).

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

A backend registration supplies #rref("ZKVM-31") operations and explains how it meets B1, B3 and B4. It records assurance per property and B1 and B2 gaps in Table~13 and unproved dependencies in @sec-zkvm-assumptions.

#table(columns:(auto,1fr),
  [B1. Knowledge soundness],[B1 requires KS (#msec("sec-premises")) with the guest input as witness and the backend’s knowledge error. For Groth16, extract a verified succinct receipt first, then apply B1 to it.],
  [B2. Zero knowledge],[B2 requires ZK (#msec("sec-premises")) given the journal, the other public inputs and the observations in @sec-zkvm-learns.],
  [B3. Public input binding],[The verifier checks the proof against the claim digest. Under collision resistance, an accepted receipt fixes the program and every journal byte.],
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

#rid("ZKVM-33") For each digest below that a product computes, it MUST hash the specified preimage with entry H (P and V) or its sole H (G) (#mreq("VCQ-HASH-1"), #mreq("VCQ-HASH-2")). The guest request has no hash selector.

#table(columns:(auto,1fr),
  [P, V],[Artifact digest in EstablishKey and open-issuer nonce],
  [P, G],[Suite 1 identity and dataset commitment],
  [P, V, G],[Policy and guest request digests],
)

#rid("ZKVM-34") The entry H MUST be `urn:sparq:vcq:hash:sha-256` #cite("FIPS180-4"). Supports and EstablishKey MUST fail for any other entry H. Every approved guest implements SHA-256. Using the main specification's `urn:sparq:vcq:hash:poseidon2-bn254` #cite("POSEIDON2") for these digests changes #rref("ZKVM-24") and Verify, requiring a new method IRI.

The approved image and expected journal bind entry H #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-binding")).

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

For the #dfn[limits text] (#rref("ZKVM-12"), #rref("ZKVM-15")), replace each placeholder, brackets included, with its effective decimal value on this single line.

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

For n bytes, `proofValue` is `u` plus `ceil(4n/3)` characters (#mreq("VCQ-DOC-8")). JSON whitespace and metadata preclude assuming proof uniqueness. VerifyReceipt uses the entry image and hashes the journal. Only the verifier parameter digest in metadata affects Verify. VerifyReceipt checks it against the inner receipt’s digest.

#rid("ZKVM-38") For Groth16, P MUST serialize with `to_vec` #cite("SERDE-JSON") using a derived Serde type whose sole field `receipt` holds the pinned `Receipt` with its inner claim pruned to the digest. Each proof byte appears in decimal.

== Method-specific encodings <sec-zkvm-encodings>

=== Word encoding <sec-zkvm-words>

#rid("ZKVM-14") P, V and G MUST use the #dfn[word encoding] below. For byte output, concatenate `u32le` of successive words.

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

Encode the guest request’s effective limits as ten words (#rref("ZKVM-14"), #rref("ZKVM-18"), #rref("ZKVM-24")) in the order `datasetBytes`, `datasetQuads`, `resultRows`, 16, `canonQuads`, `canonInputBytes`, `canonOutputBytes`, `canonHashCalls`, `canonPermutationSteps`, 0 (`OutgoingBlankNodeClosure`).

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

At Build step 1 the holder service retains each graph and issuer record from Obtain Credential Graph, the proof configuration from the suite’s Verify Proof and the Merkle tree salt, if applicable, from #mrk("MRK-44") step 5. It passes them to Order and includes them in the witness for Evaluate and Prove. Build step 2 calls `Order(request, entry, mode, credentials)` with the chosen mode. Failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("ZKVM-19") Order MUST perform these steps sequentially, returning sequence C or failure.

+ Require at least one credential. In each issuer record, require `profile` to match the suite profile and `identifier` to match the suite name.
+ Enforce #rref("ZKVM-9") and #rref("ZKVM-21").
+ Compute m, d and e according to the suite. In either mode, require m to equal the issuer record's `signedMessage`. Fail on any repeated e or repeated d.
+ In hidden mode, require a valid suite signature on each m under the corresponding issuer record’s key.
+ For open issuers, require the same `issuer` and key for every occurrence of a method `id`.
+ Build the authorization table per Table~5 and enforce #rref("ZKVM-8").
+ Return credentials sorted lexicographically by ascending unsigned bytes of d.

Build step 3 enforces the applicable limits of Tables 8 and 9.

The identity check rejects repeated credentials even across different tree salts (#mreq("VCQ-DAT-5"), #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm")).

== GraphName, the dataset text and the issuance link <sec-zkvm-dataset>

#rid("ZKVM-20") `GraphName(request, entry, i)` MUST return a blank node labelled `g` plus decimal i, starting at `g0`.

Definition 1 (#msec("sec-input")) requires these names. G never reads them because #rref("ZKVM-4") rejects `GRAPH`.

#rid("ZKVM-30") Build step 3 MUST prefix each blank node label in credential graph i with `k`, decimal i and `_`. Use canonical labels for RDFC suites and leaf labels for the Merkle suite.

For the dataset text, visit credentials in C order and quads in #rref("ZKVM-18") order. Write one line per occurrence, including shared quads. Use canonical N-Triples #cite("RDF12-N-TRIPLES") with #rref("ZKVM-30") labels, lowercase language tags (Convert Payload step 4) and no IRI `UCHAR`. Separate subject, predicate and object with single spaces. Append a space, a full stop and LF. G queries the resulting triple set as the default graph. G omits named graphs and the issuer graph `vcq:verifiedIssuers` (#mreq("VCQ-DAT-1")).

G5, G6 and G11 use the same complete set of credential quads for the signed message and the query (#mreq("VCQ-ISS-4"), #msec("sec-conversion")). #rref("ZKVM-21") covers Convert Payload steps 4–6. For the profile steps and Convert Payload steps 1–3 on JSON outside G, the holder service follows Table~1 row 8a and the verifier relies on the issuer premise (@sec-zkvm-trust).

#rid("ZKVM-21") Order and Prove MUST fail for a credential in any of the following cases.

- The graph or proof configuration contains a named-graph quad, triple term or base-direction literal.
- The graph uses the predicate `sec:proof`, `sec:proofValue` or `vcq:verifiedIssuer`.
- The number of nodes of type `cred:VerifiableCredential` in the graph differs from one.
- That node has zero or multiple `cred:issuer` values, its issuer differs from the row issuer IRI, or it has no `cred:credentialSubject` value.
- In suite 1, a literal in the graph or proof configuration has a lexical form containing a code point forbidden by #mrk("MRK-62") after decoding N-Quads escapes.

== Commit <sec-zkvm-commit>

`Commit(request, entry, policy, mode, C, salt)` takes the resolved policy, C with issuer records and a nonzero 32-byte salt. It returns a 32-byte commitment k or fails.

#rid("ZKVM-28") For holder-chosen credentials, P MUST draw 32 fresh uniform bytes per presentation from a source suitable for generating keys and MUST redraw all-zero values. For an agreed commitment, P MUST use its salt. Commit MUST fail on an all-zero salt.

#rid("ZKVM-22") Build the Table~5 rows from the policy and issuer records. Compute the #rref("ZKVM-15") policy digest with those rows, the selected mode, entry suite and entry limits. Commit MUST return H of these bytes concatenated in order.

+ For all suites, start with `tag(sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5)`.
+ Append the policy digest, the salt and `u32le(count(C))`.
+ Append d ∥ c for each credential in C order.

The #dfn[committed data] (#mreq("VCQ-STM-3")) are whole graphs (inputs to d) and proof configurations (inputs to c) in C order. They fix m, the issuer via `cred:issuer` and the method via the proof configuration. The policy digest covers the key. Commit excludes signatures and source JSON. It reads only the resolved policy and entry parameters from the request. Agreement fixes the mode, suite, limits, rows and entry H (#mreq("VCQ-REQ-20")).

Commit equals full-disclosure Commit under the six conditions in #cite("ZKSPARQL-DISCLOSURE") (#link("../zksparql-disclosure-methods/#sec-disc-commit")[FD Commit]).

== EncodeResult, DecodeResult and the expected journal <sec-zkvm-statement>

In statement x (#msec("sec-statement")), `x.result` holds `CanonicalResult` bytes (#msec("sec-canonical-result")). Result alternative 0 holds a string list `vars`, an order word and a list of SELECT tuples. Alternative 1 holds a boolean and alternative 2 a string.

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
+ Return CanonicalResult for SELECT.

*Test result limits(request, entry, r)* reports a limit failure for any exceeded Table~8 result bound. For SELECT, count solutions in r order, result table triples and bytes, and output bytes. For CONSTRUCT, count graph triples, line bytes and the bytes of r.

G applies all eight Table~8 limits. V applies the work limits only at EncodeResult step 4 and DecodeResult step 2.

Normal-form and result-limit tests propagate encoding and decoding failures. #rref("ZKVM-23") propagates all failures. Preserve limit failures as such. Evaluate step 6 and Prove step 3 translate failures to `PROOF_CREATION_ERROR`. Failure at Verify step 4 raises `METHOD_PROOF_ERROR` at the service (#mreq("VCQ-MTH-10")).

#rid("ZKVM-32") On success Evaluate MUST return the normal form r from G12. Verify MUST fail for any result outside normal form.

For a fixed request and entry, EncodeResult is injective on accepted results and successful round trips are idempotent (assumed, SA1, #mreq("VCQ-MTH-10"), #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-guest")).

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
  [`entry`],[Verify step 3 compares the entry with the service’s selection from the stored request (#mreq("VCQ-STM-5")). The image ID fixes the program and H. The backend selects the receipt check. The policy digest covers the suite and limits.],
  [`policy`],[Verify step 3 checks the resolved policy. The nonce identifies its form. The policy digest covers listed rows and h covers the rest. For open issuers, the policy is the constant `open` and revealed records supply the rows.],
  [`inputCommitment`],[The journal contains the commitment. For agreed inputs, the guest request digest also covers it.],
  [`result`],[The journal contains the encoded result. Verify checks normal form.],
  [`signatureMode`],[The policy digest covers the mode. The journal lists messages only in revealed mode.],
  [`revealedRecords`],[Check Revealed Signature Records supplies the checked records. Verify step 3 checks the indices or the empty list. The journal fixes the count, method IRIs and messages. #rref("ZKVM-23") step 2 checks the profile and suite. For open issuers, the rows fix the issuer and key. `signatureValue` and `controller` lie outside x.],
  [`resultKind`],[Verify step 3 compares it with ResultKind (#rref("ZKVM-5")).],
)

== Evaluate and Prove <sec-zkvm-prove>

The holder service runs `Evaluate(request, entry, policy, mode, C, salt)` with the resolved policy for consent. It returns canonical result bytes r with k if available, or an error. The #dfn[witness] comprises ordered credentials with graphs, proof configurations, issuer records, signatures, applicable tree salts and the dataset salt.

The #dfn[input conditions] are G1–G5, G7, G8, G10, the G6 signature check in hidden mode and the G9 equality check if the guest request specifies agreement (@sec-zkvm-relation).

#rid("ZKVM-37") P MUST fix one bound on total session cycles per configuration before its first Evaluate or Prove. P MUST stop each Execute and ProveRun call (one guest input per call) when the cycles reported by the zkVM reach that bound. The same bound applies separately to both calls on one input. Reaching it causes `PROOF_CREATION_ERROR`.

Create step 8 runs Evaluate with the step 9 salt and propagates errors. It applies all result checks to r, including size and whether `resultGraph` can carry a CONSTRUCT result. Only step 9 compares k with an agreed commitment. A missing or unequal k at that step raises `INPUT_COMMITMENT_MISMATCH_ERROR`.

*Evaluate* raises `RESULT_NOT_PROVABLE_ERROR` on refusal and `PROOF_CREATION_ERROR` on creation failure.

+ For a query passing #rref("ZKVM-4"), refuse first if C meets #rref("ZKVM-7") case 2. Run Supports then EstablishKey. Either error causes creation failure.
+ Run `Commit(request, entry, policy, mode, C, salt)`. On failure leave k absent.
+ Form the Table~10 credential records with Table~11 proof bytes per #rref("ZKVM-18"). Any error, #rref("ZKVM-9") or #rref("ZKVM-21") violation or exceeded capacity causes creation failure.
+ Form the guest request (@sec-zkvm-statement) with Table~5 rows in ascending UTF-8 byte order of method IRI. Use the dataset choice for holder-chosen credentials even for an agreed commitment. If Commit failed, substitute a temporary nonzero 32-byte salt drawn uniformly at random and keep k absent. Encode the guest request, records in C order and salt. Any error or #rref("ZKVM-18") violation causes creation failure.
+ Execute the approved file on this input. Reaching the #rref("ZKVM-37") bound causes creation failure. Any other abnormal end causes refusal.
+ Run DecodeResult on the journal result member to get r. Any error, failed normal-form or result-limit test, or journal commitment differing from a present k causes creation failure.
+ Return r and any k.

When the agreed commitment matches, both guest runs refuse or both publish the same result member #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm")).

*Prove*

After consent, Create step 12 calls `Prove(request, entry, x, witness)` without method release approval (#msec("sec-operations")). Create raises `RESULT_NOT_PROVABLE_ERROR` on refusal and `PROOF_CREATION_ERROR` on failure.

+ Run Evaluate step 1 on witness C. Check the statement or fail. Repeat Evaluate steps 3 and 4 with the witness, `x.policy`, `x.signatureMode`, the unchanged witness salt and the dataset choice from `request.inputCommitment`. Fail on error or unmet input conditions.
+ Execute the approved file on that input. Reaching the bound causes failure. Any other abnormal end causes refusal (#mreq("VCQ-ANS-6")).
+ Require `x.result` to pass the result limits and normal-form test. Compute J per #rref("ZKVM-23"). Fail on error or any byte difference between J and the execution journal.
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
  [G2],[The nonce and salt each contain a nonzero byte. The limits meet #rref("ZKVM-12"). The rows meet the common #rref("ZKVM-8") tests (1…16 rows, distinct method IRIs, IRI lengths and key validity). The policy digest covers the checked rows. Order, guest request formation and #rref("ZKVM-23") check the policy form.],
  [G3],[The input contains 1…4 credentials and meets Table~11 proof lengths and Table~9 capacities 4–14. Each line of a graph or proof configuration counts as one quad.],
  [G4],[Each proof configuration meets #rref("ZKVM-9") with a row for its method.],
  [G5],[For each credential, G derives m, d and e from its quads, proof configuration and any tree salt under the suite rules.],
  [G6],[In hidden mode, each credential’s first 64 proof bytes form a valid suite signature on m under the row key and J lists no messages. In revealed mode, J lists the method IRI and m of each credential in C order.],
  [G7],[No #rref("ZKVM-21") exclusion applies. The #cite("URL") parser without a base URL parses each proof configuration’s method IRI without validation errors. For example, `https://user@example.org/key` fails. G compares and hashes IRIs as written.],
  [G8],[All e values are distinct, all d values are distinct and C is in ascending d order.],
  [G9],[J contains the #rref("ZKVM-22") commitment for C, the salt and guest request values, matching any commitment in that guest request.],
  [G10],[The dataset text of C meets `datasetBytes` and `datasetQuads`.],
  [G11],[R answers the query on the graph defined by the dataset text per #rref("ZKVM-6"). It preserves the result and order the procedure selects.],
  [G12],[J contains version 5, the guest request digest (#rref("ZKVM-16")), the corresponding dataset word and a result member. For queries passing #rref("ZKVM-4"), f and r for R (#rref("ZKVM-7") case 1) both pass the result limits, r is in normal form and the member equals EncodeResult of r.],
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

The verifier relies on the operator to establish #rref("ZKVM-24"), including decision order and #rref("ZKVM-7"). It trusts the compiler and the receipt verifier with its parameters and accepted control identifiers. It relies on the image ID to identify the approved guest and on the pinned backend for B1, B3 and B4. Groth16 also requires a correct succinct verification circuit and Table~6 setup. The receipt attests to the identified execution.

Assume SHA-256 collision resistance and issuer signature resistance to #dfn[forgery] (signing a new message validly without the signing key). The verifier relies on its service for the checks in @sec-zkvm-soundness, including its open-issuer decision. Privacy also requires B2 and the salt conditions of @sec-zkvm-pq.

Under listed keys, an #dfn[accepted issuer] is the issuer of a resolved policy row. Under open issuers, it is an issuer that passes #mreq("VCQ-AUT-5") at Verify Answer Presentation step 14. The #dfn[issuer premise] is that each accepted issuer signs a graph and proof configuration only from a secured credential that Obtain Credential Graph admits under the suite profile, yielding an issuer record (#mreq("VCQ-ISS-1")). Under open issuers the premise applies only after that decision. Trust each accepted issuer for the content used.

#note[With honest parameters, knowing the combined Groth16 setup secret breaks soundness while the proof still hides the witness for fixed public inputs #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).]

== Stated assumptions <sec-zkvm-assumptions>

#table(columns:(auto,1fr),
  [SA1],[Assume G1–G12 and the profile checks listed in #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm")) establish S1–S4 (#msec("sec-statement")). Assume distinct values of one type have distinct word encodings. Assume the result and binding properties in @sec-zkvm-statement and @sec-zkvm-binding. The #dfn[document premises] are that each passing graph and proof configuration has a JSON source meeting #mreq("VCQ-DOC-1"), using only protocol contexts and converting under the suite profile. No independent review or machine proof exists.],
  [SA2],[Assume EUF-CMA (#msec("sec-premises")) for revealed suite 0 with verification permitted by #cite("VC-DI-EDDSA").],
  [SA3],[Assume honest evaluation succeeds on eligible, unrefused inputs and proof production yields a verifying receipt for approved guests within capacities, evaluation limits and #rref("ZKVM-37") bounds.],
  [SA4],[Assume random-function hiding (RF-SHA256) for commitments with an independent, secret, high-entropy salt (#rref("ZKVM-28")). An agreed salt qualifies only if the holder generated and protected it the same way. Assume RF-SHA256 for revealed suite 1 quads with a fresh, unpredictable tree salt per credential.],
  [SA5],[Assume the service challenge store meets STORE (#msec("sec-premises")).],
  [SA6],[Assume B1 for 3.0.6 with the selected parameters, including recursion. This assumption covers both backends against classical adversaries and succinct receipts alone against quantum adversaries. No property depends on quantum Groth16 knowledge soundness.],
  [SA7],[Assume B2 for one 3.0.6 Groth16 proof under the Table~6 setup against either adversary. No B2 assumption covers succinct receipts. No analysis of the pinned version is known.],
  [SA8],[For #mreq("VCQ-STM-1"), a classical adversary, which may own accepted keys, obtains signatures from honest keys (#msec("sec-statement"), Definition 7) on chosen credentials and submits a presentation for a stored request selecting this method. Before the run, fix bounds n on distinct honest accepted keys (listed row count or service decision bound for open issuers) and q on signatures obtained across those keys and all IRIs. Let E be false acceptance (#msec("sec-statement"), Definition 7) with the B1 extractor. Assume `Pr[E] ≤ ε_KS + ε_CR + n·ε_SIG`. The knowledge error `ε_KS` includes both layers for Groth16. For the adversary combined with the B1 extractor, `ε_CR` is the SHA-256 collision probability and `ε_SIG` bounds forgery per key given all accepted keys and at most q signatures.],
  [SA9],[Assume Groth16 VerifyReceipt requires the default 3.0.6 parameter digest in the inner receipt and metadata and the normal-end claim digest for the supplied image and journal. Evidence is source inspection without external review or testing.],
)

== Soundness and completeness <sec-zkvm-soundness>

Under @sec-zkvm-trust, SA1, SA6, SA8 and SA2 where applicable, classical service acceptance establishes S1–S4 within SA8's error bound #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm")).

For listed keys, method and preceding service checks establish distinct admitted credentials and their commitment at Verify Answer Presentation step 13 (S1–S2, assumed, #mreq("VCQ-MTH-3"), #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm")).

For open issuers, S1 at step 13 depends on SA1's document premises and Accept still requires the step 14 issuer decision (#mreq("VCQ-AUT-5"), #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm")).

For admitted queries the verified answer covers the default graph and meets request limits (S3–S4, assumed, #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm")).

Under #mreq("VCQ-STM-2") an honest holder can obtain acceptance with a common approved program, a shared implementation of the combination with a mode the request lists, credentials passing Order, the fixed evaluation's unrefused G12 result, matching agreement if present and all execution, proof and presentation bounds met (assumed, SA3, #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm")).

S1 attributes matches only to some accepted issuer in the table, so verifiers needing one issuer can restrict `IssuerKeys` to it #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm")).

== Binding, freshness and possession <sec-zkvm-binding>

Under B3, SA1 and SHA-256 collision resistance (CR-SHA256), an accepted receipt fixes every Table~12 field including the request configuration #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-binding")).

Accept consumes the challenge once under STORE for freshness, with h associating the request (assumed, SA5, #msec("sec-sec-replay"), #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm-binding")).

A recipient can forward a presentation. Acceptance establishes an extracted witness within the SA8 bound and, in hidden mode, implies access to issuer signatures subject to B1 error. It identifies no presenter and proves no possession after the request #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-binding")).

== Resource exhaustion <sec-zkvm-limits>

Per-input limits allow at most one receipt check per Verify. Operators need separate controls for repeated requests.

== Key and parameter handling <sec-zkvm-keys>

Both operators need trusted builds and approvals, and both use one approved file, because different builds of one source can yield different image IDs. Development mode admits placeholders, and operators can disable it in production builds where supported.

== Cryptographic agility and lifetime <sec-zkvm-agility>

A replacement guest needs a new approval and entry, and operators should record verification time separately because receipts attest only to execution.

== Security against classical and quantum adversaries <sec-zkvm-pq>

Table~13 uses SHA-256, the Table~4 suite numbers and the adversaries in #msec("sec-adversaries"). Assumed marks a stated premise, Open a missing argument, Fails a defeated property and n/a an absent mode. Conditions are cumulative. See #msec("sec-premises") for the named premises and #cite("ZKSPARQL-SECURITY") for estimates, lettered reasons and assurance.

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
  [Hidden unlinkability with fresh salts],[Fails (m)],[Fails (m)],[Fails (m)],[Fails (m)],[Fails (m)],[Fails (m)],
  [Replay resistance],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],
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
  [Hidden unlinkability with fresh salts],[Fails (u)],[Fails (u)],[Fails (u)],[Fails (u)],[Fails (u)],[Fails (u)],
  [Replay resistance],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],[Assumed (n)],
  [Answer soundness S1–S4],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],[Assumed (o)],[Fails (p)],
)
]

#table(columns:(auto,1fr,auto,1fr),
  [a,b],[SA6 for succinct receipts, resting on conjectured soundness],[c],[No B2 argument covers succinct receipts.],
  [d],[EUF-CMA, SA2 for revealed suite 0],[e],[DL-Ed25519, DL-P256],
  [f],[m contains the unsalted d.],[g, h],[SA4 governs g. The registered suite 2 assessment excludes the host’s revealed extension, which exposes d as in f.],
  [i,j],[SA1, B3, CR-SHA256],[k,l],[SA4, RF-SHA256],
  [m,u],[Every configuration is linkable under #mreq("VCQ-MTH-11").],[n],[SA5],
  [o],[SA1, SA6, SA8],[p],[Issuer authenticity fails.],
  [q],[SA6],[r],[DL-BN254],
  [s,t],[SA7, SA9],[],[],
)

Only succinct receipts have assumed quantum knowledge soundness and neither backend has a recursion analysis for this version #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

Execution privacy remains open for succinct receipts and assumed for individual Groth16 receipts even against quantum observers #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

#mreq("VCQ-STM-1") is unmet for open issuers without a service bound on accepted keys and for every configuration against quantum adversaries #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

Statement and commitment binding depend on collision resistance, while commitment hiding requires the secret salt and random-function premise #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

= Privacy Considerations <sec-zkvm-privacy>

This section is non-normative.

== What the verifier learns <sec-zkvm-learns>

The verifier sees the result, commitment, signature mode and resolved policy. Revealed records expose credential count, indices, profiles, cryptosuites, method IRIs, messages and key sharing. Listed policy shows candidate rows and resolves revealed methods to issuer and key. Open records supply both directly.

Outside the statement the verifier sees revealed issuer signatures and the controllers stated by the holder for open issuers. In all modes it observes proof length, claim or digest, parameter digest, metadata, any succinct control identifier and whether and when an answer arrives. The holder service can mask errors (#mreq("VCQ-ALG-14")).

As #mrk("MRK-51") requires, the table classifies the values in #mrk("MRK-34") groups 2 and 3 for suite 1. This suite never splits c into halves.

#table(columns:(auto,1fr,1fr),
  table.header([Value],[Hidden],[Revealed]),
  [m],[Private G5 computation],[Public `signedMessage` in journal],
  [Signature],[Private guest input],[Observed `signatureValue` checked by service],
  [Key],[Public candidates, private choice],[Public listed or open key. Policy digest covers both forms.],
  [c],[Private],[Private, bound to m by #mrk("MRK-18")],
  [Creation time],[Private in the proof configuration],[Private, bound through c to m],
  [Method],[Private choice],[Public beside m in journal],
)

Arrival time can reflect guest work even when recursion conceals execution length #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

== What stays hidden, and on what assumption <sec-zkvm-hiding>

Under B2 and SA4, hidden mode conceals quads, signatures, credential count, selected rows and dataset salt beyond the journal and observations. A sole candidate row is evident #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

Knowing the dataset salt enables testing candidate commitments and, with revealed Merkle messages, testing proof configurations jointly without guessing quads #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-guest")).

Revealed suite 0 enables direct tests of content guesses while suite 1 content hiding depends on SA4 #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

== Linkability <sec-zkvm-link>

#mreq("VCQ-MTH-11") defines request-determined (D), fresh (F) and recurring values and unlinkability. The main specification classifies entry and mode selection.

#table(columns:(1fr,2fr),
  table.header([Carrier],[Classification across supported combinations unless qualified]),
  [Statement policy],[D],
  [Journal result in MP],[Result itself, potentially recurring],
  [Entry key, succinct claim or Groth16 claim digest],[Image ID D],
  [Journal version and dataset word],[D],
  [Journal guest request digest],[Listed D, open recurring (SA1)],
  [Journal commitment],[Agreed recurring, holder-chosen with fresh salt F under #rref("ZKVM-28") and SA4],
  [Succinct receipt],[The proof, outside members including the control identifier and MP length are recurring.],
  [Groth16 receipt],[Version, image and parameters are D. Other fields outside the proof are fixed given the version, image and journal (SA9). The preceding rows classify the journal fields. The claim digest is recurring when the journal varies beyond request-determined values. The proof and MP length are recurring.],
  [Revealed suites 0 and 1, either policy],[The record count, each `credentialIndex`, journal m and method IRI, signature, issuer and key from lookup or open record are recurring.],
  [Open record],[The holder-stated `controller` is recurring.],
  [Hidden],[The empty journal message list is D.],
)

Every configuration is linkable beyond its result under #mreq("VCQ-MTH-11") even with hidden signatures and fresh salts (#cite("VC-DATA-MODEL-2.0") § 5.7, #cite("ZKSPARQL-SECURITY"), #analysis("sec-sec-zkvm-verdicts")).

Identifying results can correlate holders across verifiers and credentials regardless of salt or mode #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

== The holder's choices <sec-zkvm-choices>

Choosing an offered entry or mode can disclose information, as can selecting eligible credentials for holder-chosen input. The guest fixes the answer. Create step 11 shows the Evaluate result, explains @sec-zkvm-learns for the policy and mode and obtains approval or a covering rule (#mreq("VCQ-ALG-8"), #msec("sec-priv-consent")). Step 14 checks the actual presentation and withholds it unless covered.

== The prover and third parties <sec-zkvm-third>

A delegated prover reads graphs, proof configurations and salts in both modes and issuer signatures in hidden mode #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

Results can expose other people named in credentials and revealed suite 0 can confirm guesses about them #cite("ZKSPARQL-SECURITY") (#analysis("sec-sec-zkvm-verdicts")).

= Appendix A: Test vectors <sec-zkvm-vectors>

This section is non-normative.

#cite("ZKSPARQL-IMPL") tracks publication of JSON vectors keyed by requirement (#mreq("VCQ-MTH-7")). See `index.json` at #link("https://w3id.org/sparq/vcq/vectors/")[`https://w3id.org/sparq/vcq/vectors/`] for set status. Each planned positive case covers SELECT, ASK and CONSTRUCT on both backends with SHA-256, approval data and operation inputs and outputs. The plan groups negative and guest approval cases by operation.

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

#cite("ZKSPARQL-IMPL") details the Table~3 tests. Executor cases including P-256, ML-DSA-44, ES256 and the ECDSA SD and BBS base proofs end at the journal. Receipt generation and image approval remain separate.

*Table 14. Entry points at `4b18f3d58`*

#table(columns:(auto,1fr),
  [Low-level host],[`zk/sparql-evaluator/host` supports seven suites in hidden mode. In revealed mode it checks detached signatures against journal messages for Ed25519 RDFC and Merkle, P-256 RDFC and ML-DSA-44 RDFC.],
  [Protocol host],[`host/src/vcq_authenticated.rs` admits only hidden `eddsa-rdfc-2022` and `mldsa44-rdfc-2024` with listed keys.],
  [Answers adapter],[With a runner, `proof-methods/answers` offers all seven suites in hidden mode with listed keys. It accepts default-graph SELECT and ASK subject to the Table~3 result restriction. Native development replay uses a separate IRI.],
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
    Unofficial Proposal Draft, 14 December 2026, revision of 24 December 2026. `zk-merkle-cryptosuite`.]),
  ("ZK-TERM-ENCODINGS", [sparq project.
    #link("../zk-term-encodings/")[_RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs_].
    Unofficial Proposal Draft, 24 December 2026. `zk-term-encodings`.]),
  ("ZKSPARQL-ANSWERS", [sparq project.
    #link("../zksparql-answers/")[_SPARQL Query Answers over Verifiable Credentials_].
    Unofficial Proposal Draft, 24 December 2026. `zksparql-answers`.]),
))

== Informative references <sec-zkvm-refs-informative>

This section is non-normative.

#references((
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
    Unofficial Proposal Draft, 24 December 2026. `zk-columnar-credentials`.]),
  ("ZK-SIGNATURE-ALGORITHMS", [sparq project.
    #link("../zk-signature-algorithms/")[_Poseidon2 Signature Algorithms for Verifiable Credentials_].
    Unofficial Proposal Draft, 24 December 2026. `zk-signature-algorithms`.]),
  ("ZKSPARQL-DISCLOSURE", [sparq project.
    #link("../zksparql-disclosure-methods/")[_Disclosure Proof Methods for SPARQL Query Answers_].
    Unofficial Proposal Draft, 24 December 2026. `zksparql-disclosure-methods`.]),
  ("ZKSPARQL-IMPL", [sparq project.
    #link("../zksparql-implementation-report/")[_Implementation Report for SPARQL Query Answers over Verifiable Credentials_].
    Non-normative report, 24 December 2026. `zksparql-implementation-report`.]),
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("ZKSPARQL-TEE", [sparq project.
    #link("../zksparql-tee-method/")[_Trusted Execution Proof Method for SPARQL Query Answers_].
    Unofficial Proposal Draft, 24 December 2026. `zksparql-tee-method`.]),
))
