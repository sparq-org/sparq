#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Disclosure Proof Methods for SPARQL Query Answers")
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
#let mrk(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-merkle-cryptosuite/#req-" + lower(id)))[#id]
  } else [#id #cite("ZK-MERKLE-CRYPTOSUITE")]
}
#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else [#id #cite("ZK-TERM-ENCODINGS")]
}

#let decl(n) = context {
  if target() == "html" {
    html.elem("span", attrs: (id: "decl-" + n))[#n]
  } else { text(n) }
}

#let compact(body) = context {
  if target() == "html" { body } else { text(size: 8.5pt, body) }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This section is non-normative.

  Both methods answer #cite("ZKSPARQL-ANSWERS") requests with listed issuer keys in `disclosed` mode.
  Full disclosure proves exact ASK or SELECT answers over whole credentials, including datasets the holder and verifier agreed on beforehand.
  Selective disclosure establishes `true` for positive ASK queries over mandatory and selected statements.
  Classical and quantum assurances depend on the cryptosuite and hash.
]

#sotd()
This section is non-normative.

#cite("ZKSPARQL-ANSWERS") is the main specification. Both methods have an unaudited research prototype in sparq’s `proof-methods/answers` (@sec-disc-status, #cite("ZKSPARQL-IMPL")).

= Introduction <sec-disc-intro>

== Overview <sec-disc-overview>
This section is non-normative.

A #dfn[disclosure proof method] gives `Verify` whole credentials for full disclosure (FD) or secured views for selective disclosure (SD). `Verify` checks each issuer proof, builds the dataset and evaluates the query (@sec-disc-verify, #msec("sec-statement")). FD can establish the absence of matches in the selected credentials.

== Terminology <sec-disc-terminology>

Both methods use the main specification’s prefixes and terms (#msec("sec-terminology")), credential graphs (#msec("sec-conversion")) and canonical results (#msec("sec-canonical-result")).
The request’s proof method #dfn[entry] (#msec("sec-entries")) identifies the method by its IRI in @tab-declaration. The symbol `h` denotes the request digest and `k` denotes the dataset commitment. A #dfn[JSON pointer] locates a JSON value #cite("RFC6901").

A #dfn[suite row] specifies the method IRI, issuance profile, cryptosuite identifier, issuer key type and method inputs (@tab-suites).
A #dfn[configuration] (`cfg`) pairs the row selected by `entry.parameters.suite` with an independently chosen effective hash (@sec-disc-hash). Four rows and two hashes yield eight configurations. Each entry uses one configuration for all credentials.

A #dfn[disclosed credential] is a whole credential or secured view carried in the method proof with its `proof`.

#table(columns:(1fr,1fr,1.2fr),
  [Form],[Source],[SHA-256 digest],
  [#dfn[Canonical document]],[Credential graph],[#dfn[Document hash] (`documentHash`)],
  [#dfn[Canonical proof configuration]],[Proof options canonicalized by the suite],[#dfn[Proof-configuration hash] (`proofConfigurationHash`)],
)

Both forms are canonical N-Quads in UTF-8 with RDFC-1.0 blank node labels (#dfn[canonical labels], #cite("RDF-CANON")).
The #dfn[view hash] (`viewHash`) is the effective hash of a view’s canonical document.

In SD a #dfn[base proof] secures a whole credential. Its mandatory pointers select the #dfn[mandatory N-Quads] that every view contains.
Add Derived Proof (@sec-disc-derive) combines them with N-Quads selected by the holder service’s JSON pointers to form a #dfn[derived credential]. Its #dfn[derived proof] shows that the issuer authenticated the disclosed N-Quads.
The base proof gives the holder a secret #dfn[label key]. The suite uses this hash-based message authentication code (HMAC) key to label blank nodes in views.
Where defined, a #dfn[base-proof identity] is a value the verifier can compare across all derivations to recognize a common base proof.

For `ecdsa-sd-2023`, the issuer generates a P-256 #dfn[proof-scoped key pair] per base proof #cite("FIPS186-5") #cite("VC-DI-ECDSA"). The private key signs each non-mandatory N-Quad. The #dfn[proof-scoped public key] appears in the base proof and every derived proof. The issuer’s #dfn[base signature] authenticates the proof configuration, that public key and the mandatory N-Quads (#rref("DISC-21")).

For `bbs-2023`, the issuer signs a sequence of messages, one per non-mandatory N-Quad, together with the #dfn[BBS header] (`bbsHeader`). The header concatenates the hash of the canonical proof configuration and the hash of the mandatory N-Quads.
Signature points belong to group G1 and public keys to group G2. The two groups have the same prime order.
Before proving, the generator maps messages to #dfn[message scalars], one integer modulo that order per message (#cite("CFRG-BBS") §3.5.3).
The #dfn[BBS proof] (`bbsProof`) shows knowledge of the signature and scalars while revealing selected messages.

Derivation binds the BBS proof to the bytes of the #dfn[presentation header] (`presentationHeader`). The #dfn[proof value header] consists of the first three bytes of the decoded `proofValue`. For the baseline feature option, these bytes are `d9 5d 02` for a base proof and `d9 5d 03` for a derived proof (#cite("VC-DI-BBS") Tables 2 and 4).

The FD #dfn[key table] contains all keys of the type specified by `cfg` from trust requirements that name its profile. It lists one tuple (issuer, verification method IRI, public key) per verification method IRI (#mreq("VCQ-AUT-6")). The tuples sort by the UTF-8 bytes of that IRI in ascending order.

In byte layouts, `a ‖ b` concatenates byte strings. The function `u32le(n)` encodes an unsigned integer in four bytes, least significant first. Quoted strings denote the enclosed ASCII bytes. The value `0x00` denotes one zero byte. Byte strings sort by their first differing byte, compared as an unsigned integer. A proper prefix sorts first.

== Conformance <sec-disc-conformance>

All material is normative except the abstract, document status, sections marked non-normative, examples, notes and explicitly informative cells.
Only the uppercase keyword MUST carries the force defined in BCP 14 #cite("RFC2119") #cite("RFC8174").
Each requirement starts with `[DISC-<n>]`. Each MUST governs its paragraph and the rules and data it incorporates.
Conformance for a method IRI and configuration requires both the condition below and all requirements in @tab-index for the applicable class (#mreq("VCQ-MTH-9")).

#table(columns:(auto,1fr),
  [Class],[Condition for conformance],
  [#dfn[Conforming entry] (E)],[The entry meets #rref("DISC-8") and #rref("DISC-9").],
  [#dfn[Conforming method proof] (MP)],[The bytes satisfy #rref("DISC-11") and `Verify` returns `ok` for those bytes with the given request, entry and statement.],
  [Prover (P)],[The main specification’s prover implements every method operation.],
  [Verifier component (V)],[The main specification’s verifier component implements `Verify` and every operation it calls.],
)

#rid("DISC-1") For every input to each operation, P MUST return a permitted output or, if the algorithm fails, signal the specified failure or raise the specified error.

#rid("DISC-2") For every input that step 13 of Verify Answer Presentation (#msec("sec-alg-verify")) can supply, V MUST return `ok` exactly when the `Verify` algorithm (@sec-disc-verify) returns `ok`.

= Data model <sec-disc-data-model>

== Declaration <sec-disc-declaration>

#mreq("VCQ-MTH-5") items 1–17 map in order to @tab-declaration rows
(1,2), 3, 4, 5, 6, 7, (8a,14), 8b, (8c,8d), (9,8e), 10, 11, 12, 13, 15, 17 and 18.

#let both = table.cell.with(colspan:2)
#show figure.where(kind:table): set block(breakable:true)
#figure(table(columns:(auto,auto,1fr,1fr),
  table.header([Row],[Item],[FD],[SD]),
  [#decl("1")],[Method IRI],both[FD `urn:sparq:vcq:method:full-disclosure:v2` \
    SD `urn:sparq:vcq:method:selective-disclosure:v2`],
  [#decl("2")],[Proof],[`Verify` recomputes the statement from whole credentials and a salt.],[Derived credentials and a salt],
  [#decl("3")],[Verifier],both[Anyone with the stored request, the statement, the method proof and the fixed context copies],
  [#decl("4")],[Queries],both[For SPARQL 1.2 (@sec-disc-queries), FD declares no exceptions and SD declares two under #mreq("VCQ-ANS-6"). Datatypes and value spaces follow #mreq("VCQ-ANS-7").],
  [#decl("5")],[Result in `disclosed`],[Exact answer],[Contained result, ASK `true`],
  [#decl("6")],[Trust],both[@sec-disc-sec-trust and @tab-security],
  [#decl("7")],[Disclosure],[Whole credentials and salt],[Views, derived proofs and salt (@sec-disc-priv-learns)],
  [#decl("8a")],[Compatibility],both[@tab-compat. Conversion uses the context loader (#msec("sec-issuance-model")) with only the protocol copies in #mreq("VCQ-DOC-3"). Obtain Credential Graph refuses any credential naming another context anywhere. Adding a copy requires a new method IRI.],
  [#decl("8b")],[Dataset \ (@sec-disc-order, @sec-disc-names)],[Whole credentials by ascending document hash],[At most one view per base proof, by ascending view hash],
  [#decl("8c")],[Policy and mode],both[Listed keys only, `disclosed` (@sec-disc-supports)],
  [#decl("8d")],[Credential checks],both[`Supports` fails if the request includes any credential check (@sec-disc-supports).],
  [#decl("8e")],[Request limits],both[This version fixes the limits in @tab-limits.],
  [#decl("9")],[Entry],both[@sec-disc-entry, checked by @sec-disc-establish],
  [#decl("10")],[Fixed choices],[#rref("DISC-5"), #rref("DISC-19")],[#rref("DISC-19")],
  [#decl("11")],[Public inputs],both[Steps 3, 7 and 8 of `Verify` (@sec-disc-verify) bind the public inputs (@sec-disc-sec-binding).],
  [#decl("12")],[Commitment],both[@sec-disc-commit with the effective hash],
  [#decl("13")],[`proofValue`],both[@sec-disc-proof within @tab-limits row 12],
  [#decl("14")],[Issuance link],both[Recomputation (@sec-disc-suites)],
  [#decl("15")],[Post-request possession],both[Possession by the frame assembler remains open (@sec-disc-proof). Only `bbs-2023` hides the issuer signature. Under @tab-security code G, the generator of each derived proof for `h` knew that signature and its message scalars.],
  [#decl("16")],[Entry point],both[Only `Verify` with the stored request (@sec-disc-status)],
  [#decl("17")],[Soundness, completeness],both[@sec-disc-sec-soundness],
  [#decl("18")],[Before expensive work],both[@tab-limits and @sec-disc-sec-resources],
  [—],[Test vectors],both[@sec-disc-vectors],
),caption:[Method declaration]) <tab-declaration>

== Configurations <sec-disc-configurations>

#compact[
#figure(table(columns:(auto,auto,1fr,1fr),
  table.header([`suite` (cryptosuite identifier)],[Method],[Profile and issuer Multikey],[Method inputs]),
  [`eddsa-rdfc-2022` \
    #cite("VC-DI-EDDSA")],[FD],[`vcq:DataIntegrityRdfc` Ed25519 `z6Mk…`],[32-byte public key],
  table.cell(colspan:4)[ASCII tag A `eddsa-rdfc-2022:rdfc-1.0:sha-256:ed25519-strict:assertionMethod`],
  [`ecdsa-rdfc-2019` \
    #cite("VC-DI-ECDSA")],[FD],[`vcq:DataIntegrityRdfc` P-256 `zDna…`],[33-byte compressed point],
  table.cell(colspan:4)[ASCII tag B `ecdsa-rdfc-2019:rdfc-1.0:sha-256:p256:assertionMethod`],
  [`ecdsa-sd-2023` \
    #cite("VC-DI-ECDSA")],[SD],[`vcq:DataIntegritySd` P-256 `zDna…`],[The 35 bytes of the proof-scoped public key in the derived proof value (`0x8024` followed by the compressed point) identify the base proof. The proof lacks request binding.],
  [`bbs-2023` \
    #cite("VC-DI-BBS")],[SD],[`vcq:DataIntegritySd` BLS12-381 G2 header `0xeb01`],[This row supports only the baseline feature option with the BLS12-381-SHA-256 ciphersuite #cite("CFRG-BBS"). The row defines no base-proof identity, so #rref("DISC-12") allows one credential per issuer. The presentation header binds `h` (#rref("DISC-18")).],
),caption:[Registered suites with FD `whole` coverage (#mreq("VCQ-DAT-4")) and SD `view` coverage (#mreq("VCQ-ANS-3"))]) <tab-suites>
]

A registration adds a complete row with a new `suite` value to @tab-suites. It gives an assurance level under #mreq("VCQ-MTH-6") for each applicable property.

+ Signatures resist forgery under a chosen-message attack (EUF-CMA, #msec("sec-premises")).
+ A proof verifies only under its own suite row.
+ For SD, one base proof authenticates all N-Quads of a verified view together.
+ For SD, all derivations of a base proof share a base-proof identity or the row limits each issuer to one credential.

For each hash and property in @tab-security, registration gives the assessment, grounds and assurance for each adversary. Claims cover only registered configurations.

== In-proof hash <sec-disc-hash>

The registered `inProofHash` identifiers in @tab-parameters select functions that map byte strings to 32-byte digests (#msec("sec-in-proof-hash"), #mreq("VCQ-HASH-2")). Admit Proof Method Entry refuses unregistered values (#mreq("VCQ-HASH-3")).
The #dfn[effective hash] is the function named by `entry.parameters.inProofHash`, or SHA-256 #cite("FIPS180-4") when that member is absent. The main specification defines how Poseidon2 #cite("POSEIDON2") takes byte inputs over the BN254 scalar field.

#rid("DISC-20") P and V MUST use the effective hash on unchanged inputs for `k`, FD `policyDigest` (@sec-disc-commit) and SD `viewHash`. Use the function fixed by this specification, the main specification or the cryptosuite for every other digest. Retain the suite’s internal hashes and SHA-256 for `documentHash`, `proofConfigurationHash`, `h` and the other main specification digests (#mreq("VCQ-DOC-9")). Steps 3, 5 and 7 of `Verify` bind the choice.

== Supported queries and results <sec-disc-queries>

The #dfn[normalized translation] follows #msec("sec-answers") Definition 5 but retains `ContextSolution` inside `EXISTS` and `NOT EXISTS`.
Each SPARQL 1.2 group starts with `ContextSolution`. Its single mapping holds the contextual bindings inside these forms and is empty elsewhere.
@tab-grammar identifies algebra expressions by the syntax that produces them. Paths that translate to triple patterns qualify as triple patterns.

#rid("DISC-3") P and V MUST test the normalized translation against the method’s column in @tab-grammar and, for SD, the grammar and rules for #dfn[certainly bound variables] (`cb`) below it. `Supports` fails on any violation.

#figure(table(columns:(auto,1fr,1fr),
  [Syntax],[FD `credentialGraphs`],[SD `positiveDisclosed`],
  [Query],[ASK or SELECT with a variable list or `*`],[ASK],
  [Triple patterns],both[IRIs, literals, blank nodes, variables],
  [Patterns],[Basic graph patterns (BGPs), groups, UNION, GRAPH (IRI or variable), FILTER, MINUS and subqueries of this SELECT form],[BGPs, groups, UNION, GRAPH (IRI or variable), FILTER on certainly bound variables],
  [Filter expressions],[SD expressions plus EXISTS and NOT EXISTS over FD patterns],[Variables, IRIs, literals, `= != < > <= >= && || !`],
  [Modifiers],[Projection, optional SELECT DISTINCT],[None],
),caption:[Admitted SPARQL 1.2 syntax #cite("SPARQL12-QUERY")]) <tab-grammar>

An SD pattern `P` has exactly one of the following forms. Here `P1` and `P2` are SD patterns, `t` is an IRI or a variable, and `vars(e)` is the set of variables in the SD filter expression `e`.

#table(columns:(auto,1fr),
  [SD pattern `P`],[Certainly bound variables `cb(P)`],
  [`BGP`],[Exactly the variables in the triple patterns],
  [`Join(P1,P2)`],[The union of `cb(P1)` and `cb(P2)`],
  [`Union(P1,P2)`],[The intersection of `cb(P1)` and `cb(P2)`],
  [`Graph(t,P1)`],[`cb(P1)` with `t` added if it is a variable],
  [`Filter(e,P1)`],[`cb(P1)`. The filter is allowed exactly when `vars(e) ⊆ cb(P1)`.],
)

Every solution of `P` binds every variable in `cb(P)`. These patterns belong to the monotone fragment of Definition 5. An SD ASK query true on the views stays true in every containing dataset, even with filters (#msec("sec-lemma-proof"), #cite("ZKSPARQL-SECURITY")).

Evaluate every admitted query under simple entailment (#mreq("VCQ-REQ-4")), Definition 2 of the main specification and SPARQL 1.2 extended only by `xsd:date` comparisons. Triple patterns admit any literal datatype. #mreq("VCQ-ANS-7") fixes the recognized datatypes, their value spaces and comparisons. `GRAPH ?g` ranges over credential graphs and `vcq:verifiedIssuers` (#mreq("VCQ-DAT-1")).

#rid("DISC-19") P and V MUST use the implicit timezone `Z` for every date and time comparison.

#rid("DISC-4") In P and V, `ResultKind` MUST return the method’s result kind from row 5 of @tab-declaration for mode `disclosed` and signal failure for any other mode.

#rid("DISC-5") P and V MUST put FD SELECT solutions in canonical row order (#msec("sec-canonical-result")). Break ties at the first differing cell in result variable order, comparing blank nodes by the Unicode code points of their dataset labels. Each dataset yields one canonical encoding.

For a fixed witness, each SD query exception in @tab-declaration row 4 applies to every evaluation or to none (#mreq("VCQ-STM-2")). Outside Create Answer Presentation (Create, #msec("sec-alg-create")), a direct call to `Prove` tests both at step 1.

+ If a pair violates #rref("DISC-12"), `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR` at step 6 of Create.
+ If a required presentation header differs from `h`, step 8 of Create raises `RESULT_NOT_PROVABLE_ERROR` before consent. That step also raises this error before consent for SD answers other than `true` (#mreq("VCQ-ANS-2")).

== Compatibility, issuance link and credential checks <sec-disc-suites>

#compact[
#let span(n,body) = table.cell(rowspan:n,body)
#let unsupported(n) = (
  span(n,[None]),table.cell(colspan:3,rowspan:n)[—],span(n,[No]),span(n,[None]))
#let supported(method) = (
  span(2,method),span(2,[Listed \ keys]),span(2,[`disclosed`]),span(2,[`Verify`]),span(2,[RDF \ form]))
#figure(table(columns:(auto,auto,auto,auto,auto,auto,auto,1fr),inset:2pt,
  table.header([Profile],[Identifier and key],[Method],[Policy],[Mode],[Entry \ point],[In \ sparq],[Test vector]),
  span(3,[`vcq:DataIntegrityRdfc`]),[`eddsa-rdfc-2022` Ed25519],..supported([FD]),[None],
  [`ecdsa-rdfc-2019` P-256],[One published credential],
  [`ecdsa-rdfc-2019` P-384 (a)],..unsupported(2),
  [`vcq:DataIntegrityJcs`],[`eddsa-jcs-2022` (b)],
  span(2,[`vcq:DataIntegritySd`]),[`ecdsa-sd-2023` P-256],..supported([SD]),
  span(2,[The profile check (#msec("sec-profile-sd")) verifies two published derived proofs per suite.]),
  [`bbs-2023` (baseline)],
  span(3,[`vcq:JoseCose` (c)]),[`EdDSA`],..unsupported(10),
  [`ES256`],
  [`ES384`],
  span(6,[`vcq:MerkleRoot` (d)]),[`eddsa-sha256-merkle-2026`],
  [`eddsa-sha256-merkle-salted-2026`],
  [`schnorr-poseidon2-merkle-2026`],
  [`lms-poseidon2-merkle-2026`],
  [`mldsa44-sha256-merkle-2026`],
  [`schnorr-poseidon2-merkle-pos-2026`],
  [`vcq:Columns` (e)],[`schnorr-poseidon2-columns-v2`],
),caption:[Compatibility (#mreq("VCQ-MTH-8")). Dashes mean inapplicable. The last two columns are informative (`proof-methods/answers` at `93c687c`, RDF vectors).]) <tab-compat>
]

#table(columns:(auto,1fr),
  [Case],[Conditions for support],
  [(a)],[P-384 needs an FD row for two signed SHA-384 digests and a 49-byte key.],
  [(b)],[Both signed hashes cover JSON Canonicalization Scheme (JCS) forms. An FD row specifies its own tag, the signed JCS inputs, their binding to the converted graph and the hashes for ordering and commitment.],
  [(c)],[Issuer records omit the JOSE or COSE envelope’s signing input. An FD row hashes that input into the commitment.],
  [(d)],[An FD row hashes the signed salted message into the commitment. The Merkle profile has `whole` coverage #cite("ZK-MERKLE-CRYPTOSUITE"). SD requires a new issuance profile or coverage extension defining a derived view and its coverage. The `schnorr-poseidon2-merkle-pos-2026` suite supports path openings (#mrk("MRK-54"), #mrk("MRK-56")). The other five need a new member supporting partial openings (#mrk("MRK-57")).],
  [(e)],[A columnar FD row specifies its own tag, a Baby Jubjub key encoding and a commitment hashing the signed columnar message. SD needs a profile defining authenticated views and their coverage #cite("ZK-COLUMNAR-CREDENTIALS").],
)

To establish the issuance link required by #mreq("VCQ-ISS-4"), `Verify` calls Build Input Dataset (Build, #msec("sec-alg-dataset")). Build runs Obtain Credential Graph for each disclosed credential with keys from the authorization set and constructs the dataset from all returned graphs.

The status, validity period and holder identifier are signed data that a query can access. The verifier separately checks revocation, validity at the relevant time and whether the presenter is the subject (#msec("sec-profile-establishes")).

== Proof method entry <sec-disc-entry>

#rid("DISC-8") For either method IRI in @tab-declaration, `entry.verificationKey` MUST be the empty byte string, whose multibase encoding is `u`.

#rid("DISC-9") `entry.parameters` MUST be a JSON object containing only the five required members in @tab-parameters and the optional `inProofHash`, with the values listed there. The `suite` member names a row in @tab-suites for the entry’s method. Explicit `inProofHash` values are registered (@sec-disc-hash).

#figure(table(columns:(auto,1fr,1fr,1fr),
  [Member],[FD],[SD],[Meaning],
  [`disclosure`],[`"credentials"`],[`"matchingStatements"`],[Whole or mandatory plus selected],
  [`inProofHash`],both[`"urn:sparq:vcq:hash:sha-256"` or `"urn:sparq:vcq:hash:poseidon2-bn254"`],[SHA-256 or Poseidon2 over BN254, respectively],
  [`mode`],both[`"disclosed"`],[Signature mode],
  [`parameters`],both[`{}`],[Fixed limits],
  [`profile`],[`"credentialGraphs"`],[`"positiveDisclosed"`],[@tab-grammar column],
  [`suite`],[FD suite string],[SD suite string],[@tab-suites identifier],
),caption:[Entry parameters]) <tab-parameters>

#figure(table(columns:(auto,1fr,auto),
  table.header([Row],[Quantity per method proof unless stated],[Limit]),
  [1],[Disclosed credentials],[1–4],
  [2],[FD key-table entries],[1–16],
  [3],[UTF-8 bytes per issuer or verification method IRI in FD key table],[512],
  [4],[Bytes per canonical document],[8,192],
  [5],[Bytes per canonical proof configuration],[2,048],
  [6],[Total bytes of all canonical documents and canonical proof configurations],[32,768],
  [7],[N-Quads per canonical document],[128],
  [8],[N-Quads per canonical proof configuration],[8],
  [9],[N-Quads across canonical documents],[256],
  [10],[Hash N-Degree Quads invocations per run],[64],
  [11],[Total permutations taken up at step 5.4 of Hash N-Degree Quads per run],[1,048,576],
  [12],[Method proof bytes after multibase decoding],[462,848],
  [13],[Solutions per operator (#rref("DISC-23"))],[4,096],
),caption:[Inclusive limits. Measure rows 4–9 after JSON-LD conversion and proof decoding. A run is one RDFC-1.0 canonicalization of a credential graph or its proof options in Obtain Credential Graph.]) <tab-limits>

A #dfn[reference run] uses the #dfn[reference labeling] that `toRdf` assigns to blank nodes in the converted JSON-LD dataset. Apply #cite("JSON-LD11-API") §9.1 with that conversion’s options (for credentials, Convert Payload step 2 in #msec("sec-conversion")), modified as follows.

+ In step 2 of `toRdf`, expand with `ordered` set to `true`.
+ In Node Map Generation (§7.2.2), visit the reverse map in step 6.9.3 and every other map whose traversal can issue an identifier in ascending key code point order.
+ Traverse arrays in array order.
+ Use Generate Blank Node Identifier (§7.4) for every blank node identifier, including those of anonymous and list nodes. Append a decimal counter to `_:b`. Node Map Generation and List to RDF Conversion (§8.3) share the counter. Start each conversion at zero and increment once per identifier issued.

#rid("DISC-10") P MUST refuse and V MUST reject inputs outside the applicable limits in @tab-limits. Count rows 10–11 on the reference run. In that run, sort the keys of the blank node to quads map (#cite("RDF-CANON") §4.4.3 step 3) and the blank node list in Hash N-Degree Quads step 5.4 by ascending identifier code points. Enumerate permutations lexicographically by position. If the reference run would exceed either limit, stop the run and fail the initiating Obtain Credential Graph step regardless of internal labels or traversal.

#rid("DISC-23") P and V MUST enforce row 13 on each algebra operator in the normalized translation (#cite("SPARQL12-QUERY") §§18.3, 18.4, 18.6). Count each operator’s defined output multiset or sequence with multiplicity over the complete outputs of its operands, before optimization or early exit. Include ASK patterns and operands of projection and DISTINCT. Inside EXISTS or NOT EXISTS, count separately for each solution for which the expression is evaluated. Any count above the cap triggers a limit failure. Other plans MUST fail for this limit on exactly the same inputs.

#note[A default graph holds 65 `<urn:p>` triples with distinct subjects.
`ASK { ?s <urn:p> ?x . ?t <urn:p> ?y . FILTER(?s = ?t) }`
yields 4,225 BGP solutions before filtering, exceeding row 13 despite the single boolean result.]

#table(columns:(auto,auto,1fr),
  [Rows],[Check],[Outcome],
  [2–3],[`Supports` step 6],[`Supports` fails.],
  [12],[`Verify` step 2 before `Parse`],[`Verify` fails.],
  [1],[`Verify` step 4 before Build],[`Verify` fails.],
  [10–11],[Build step 1],[Build raises `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [1, 4–9],[Build step 3],[Build raises `BOUND_EXCEEDED_ERROR`.],
  [13],[Every evaluation],[Create raises `PROOF_CREATION_ERROR` at step 8 or `Verify` fails at step 8.],
)
Verify Answer Presentation checks `maxResultSize` separately before `Verify`. SELECT size counts the outer sequence after projection and any DISTINCT.

== Proof representation <sec-disc-proof>

#rid("DISC-11") Before multibase encoding as `proofValue`, a method proof MUST be one UTF-8 JSON text #cite("RFC8259") whose value is a #dfn[disclosure frame]. This object contains exactly `request_digest` and `dataset`. The `dataset` object contains exactly `credentials` and `salt`. The members `request_digest` and `salt` encode `h` and the salt respectively as arrays of 32 numbers in byte order. Each number uses only decimal digits and lies in 0–255. The `credentials` member is a nonempty array of objects with the selected suite’s `proof`. FD supplies whole credentials and SD supplies derived credentials.

*Example 1.* In this FD fragment, `…` marks omissions.
```json
{"request_digest":[94,6,211,…],"dataset":{"credentials":[{
 "@context":["https://www.w3.org/ns/credentials/v2"],"type":["VerifiableCredential"],
 "issuer":"https://www.mcw.gov.cy/mcw/rtd/",
 "credentialSubject":{"id":"https://example.org/people/1",…},
 "proof":{"type":"DataIntegrityProof","cryptosuite":"eddsa-rdfc-2022",…}
}],"salt":[27,243,8,…]}}
```

A statement can have multiple conforming proofs. `Verify` accepts any credential order, any object member order and any insignificant whitespace.

= Algorithms <sec-disc-algorithms>

Apply #msec("sec-alg-conventions") and #msec("sec-operations").
Compute Request Digest (#msec("sec-alg-digest")) converts the stored request bytes to the `request` map and `h`. Two requests are equal exactly when their digests match. The `entry` belongs to `request`.

#table(columns:(1fr,1fr),
  [Operation failing],[Error],
  [`Supports`, `EstablishKey`, `ResultKind`, `Commit`],[The main specification defines the error for each caller.],
  [`Derive`, `Order`],[`CREDENTIAL_NOT_ADMITTED_ERROR`],
  [`Prove` step 1],[`RESULT_NOT_PROVABLE_ERROR`],
  [Other failures in `Prove`, including failure of `Verify`],[`PROOF_CREATION_ERROR`],
  [Any failed step of `Verify` in Verify Answer Presentation],[`METHOD_PROOF_ERROR`],
)

== Supports <sec-disc-supports>

`Supports(request, entry)` fails at the first unmet condition.

+ Require the request to omit all credential checks (`holderBinding`, `statusPolicy`, `validityTime`, `earliestCreated`).
+ Require `entry.parameters.suite` to name a row for this method in @tab-suites.
+ Require the implementation to support this exact configuration.
+ Require the listed-keys form of issuer policy and a `signatureMode` that includes `disclosed`.
+ Require a trust requirement naming the profile in `cfg` and listing a key of its type. Require `cryptosuite` to include the identifier in `cfg`.
+ For FD, enforce rows 2–3 of @tab-limits and require every key in the FD key table to pass the key checks in #msec("sec-profile-rdfc").
+ Apply #rref("DISC-3"). Fail if `maxPresentationBytes` is zero or if an ASK query has a `maxResultSize` of zero.
+ For SD, fail if `request.inputCommitment` is present (#mreq("VCQ-ANS-3")).
+ Return `ok`.

== ResultKind <sec-disc-resultkind>

Method selection and result checking call `ResultKind(request, entry, mode)`.

+ For `disclosed`, return the #rref("DISC-4") kind for `entry.method`.
+ Fail.

== EstablishKey <sec-disc-establish>

Admission and verification call `EstablishKey(request, entry)`.

+ Fail if `entry.verificationKey` contains any bytes.
+ Fail if `entry.parameters` violates #rref("DISC-9").
+ Return `ok`.

== Derive <sec-disc-derive>

Before Build, step 6 of Create calls `Derive(request, entry, mode, policy, credential, plan)` for each selected SD credential.
The parameter `policy` is the authorization set from step 5 of Create. The input `credential` is a held credential with a base proof or a held secured view. Its profile and issuer key come from `held`. Both SD suites accept held views selected whole by the holder service.
The optional `plan` is a selection the holder service completes without search in step 4. It lists JSON pointers for each chosen credential with a base proof. In step 6 `Derive` validates the plan and `Order` checks distinctness. Create raises no `RESULT_NOT_PROVABLE_ERROR` for the plan at that step.

+ Require `disclosed` mode and exactly one proof on `credential`. Require a base or derived proof of the suite in `cfg` and, for BBS, a `baseline` proof value header.
+ For a base proof, take the credential’s JSON pointer list from `plan` or, without a plan, let the holder service choose it.
  Run the suite’s Add Derived Proof (#cite("VC-DI-ECDSA") or #cite("VC-DI-BBS")). Supply `credential` minus `proof` as the document, the base proof as the proof, the list as the selective pointers and the context loader as the document loader.
  Convert to RDF per #msec("sec-profile-rdfc") step 3 with JCS lexical forms for `@json` and lowercase language tags.
  For BBS, set `featureOption` to `"baseline"`. If `cfg` binds by presentation header, supply `h` as `presentationHeader` (#rref("DISC-18")).
  Require success and replace the credential with the derived credential.
+ Run Obtain Credential Graph (#msec("sec-profile-sd")) with the profile in `cfg`, the credential’s JSON text and a function `keyFor` that maps each verification method IRI to its key in `policy`. Require success.
+ Return the credential, preserving held views unchanged.

== Readings of the imported algorithms <sec-disc-readings>

#rid("DISC-21") P and V MUST apply the following readings. For baseline `bbs-2023`, use the derived-proof format of #cite("VC-DI-BBS") (10 September 2026) and the operations of #cite("CFRG-BBS") draft 15.

- For `ecdsa-sd-2023`, step 4 of `parseDerivedProofValue` (#cite("VC-DI-ECDSA") §3.5.8) requires exactly 35 bytes for component two, replacing 36 per #msec("sec-profile-sd"). Retain all other checks.
  This component (`proofScopedPublicKey`) is the P-256 Multikey encoding of the proof-scoped public key (`0x80 0x24` followed by the 33-byte compressed point).
  Verify the base signature under the issuer key over `proofConfigurationHash ‖ proofScopedPublicKey ‖ SHA-256(concatenated mandatory N-Quads)`.
  Verify each other disclosed N-Quad under the proof-scoped key over its UTF-8 bytes.
- The label map in a derived `bbs-2023` proof value is an injective Concise Binary Object Representation (CBOR) map with unsigned integer keys `i` and unsigned integer values `n` (#cite("VC-DI-BBS") §§3.2.3–3.2.4).
  Decompression expands each pair to `c14n<i> → b<n>` in shortest decimal notation. Compression reverses this mapping. The expanded keys are exactly the view’s canonical labels.
- BBS ProofVerify (#cite("CFRG-BBS") §3.5.4) receives the derived proof’s presentation header unchanged. For held views, check #rref("DISC-18") at step 8 of Create, step 1 of a direct call to `Prove` and step 6 of `Verify`.
- FD Ed25519 #cite("RFC8032") uses strict verification per #enc("ENC-13"). Omit multiplication by cofactor eight and reduce the challenge modulo the Ed25519 base point order.

== Order <sec-disc-order>

Step 2 of Build calls `Order(request, entry, mode, credentials)` on admitted credentials. Each credential comes with its graph, its issuer record and, for SD, its derived proof.
#mreq("VCQ-DAT-5") distinguishes credentials by issuer and converted quads independently of salt. Build checks whole credentials and applies #rref("DISC-12") to views at step 2.

#rid("DISC-17") P MUST refuse and V MUST reject a credential if any of these conditions holds.

- The issuer record differs from `cfg` in profile, identifier or key type.
- A derived BBS proof lacks the `baseline` proof value header.
- For FD, the issuer record’s `signedMessage` differs from `proofConfigurationHash ‖ documentHash`.

#rid("DISC-12") P MUST refuse and V MUST reject SD pairs possibly sharing a base proof. This condition holds exactly when base-proof identities match (`ecdsa-sd-2023`) or issuer records have equal `issuer` values (`bbs-2023`).

+ Fail unless `mode` is `disclosed`.
+ Fail on any violation of #rref("DISC-17").
+ For SD, fail if any pair violates #rref("DISC-12").
+ For FD, set `orderKey` to `documentHash`. For SD, use `viewHash` followed by the base-proof identity where defined, or `viewHash` alone for `bbs-2023` (@tab-suites).
+ Return the credential sequence `C` in ascending byte order of `orderKey`.

== GraphName and blank node labels <sec-disc-names>

`GraphName(request, entry, i)` returns to Build a blank node labeled `g` followed by the shortest decimal spelling of the zero-based index `i` in `C`.

#rid("DISC-13") At step 3 of Build, P and V MUST replace each canonical blank node label `ℓ` in the graph at index `i` with the string formed by `c`, the shortest decimal spelling of `i`, `_` and `ℓ` in that order.

== Commit <sec-disc-commit>

`Commit(request, entry, policy, mode, C, salt)` returns `k` to step 9 of Create and step 7 of `Verify`.
Step 3 of Resolve Issuer Policy (#msec("sec-alg-policy")) computes the authorization set `policy` from the stored request’s listed keys. The sequence `C` has length `n` and includes the ordered issuer records.
Fail unless `mode` is `disclosed` and the salt contains exactly 32 bytes with at least one nonzero byte.
In the layouts below, `H` denotes the effective hash. A `for each` clause concatenates its items in the order of `C`.

#rid("DISC-15") P MUST use the agreed salt for an agreed commitment. Otherwise draw 32 bytes uniformly at random from a source suitable for key generation and retry on all zeros.

*FD*

+ Compute `policyDigest` by applying `H` to the concatenation in #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] of the zkVM specification #cite("ZKSPARQL-ZKVM").
  Use the tag for `cfg` in @tab-suites as the suite string. Mode `disclosed` omits the revealed item. Include the zkVM dataset rule, the fourteen capacities from Table 9 of that specification, `EVALUATION` and the ordered FD key table. Encode issuer and verification method IRIs in UTF-8 and keys as in @tab-suites.

  For the capacities, use the maxima in rows 1–9 of @tab-limits, then `128, 16384, 20480`, then the maxima in rows 10–11.
  `EVALUATION` is the #link("../zksparql-zkvm-method/#sec-zkvm-entry")[zkVM limits text] with every evaluation limit at its maximum. Only this digest uses the three extra constants and the text.
+ Return the following digest as `k`, retaining the literal domain even for `ecdsa-rdfc-2019`.

  ```
  H("sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5" ‖ 0x00
    ‖ policyDigest ‖ salt ‖ u32le(n)
    ‖ for each credential of C: documentHash ‖ proofConfigurationHash)
  ```

FD commits to ordered canonical documents and canonical proof configurations (#mreq("VCQ-STM-3")), excluding signatures, JSON spelling and accepted profile sets in trust requirements.
Two distinct inputs with the same digest under one hash constitute a #dfn[collision].

For inputs that both methods admit, FD and zkVM produce byte-identical values of `policyDigest` (#link("../zksparql-zkvm-method/#sec-zkvm-guest-request")[ZKVM-15]) and `k` (#link("../zksparql-zkvm-method/#sec-zkvm-commit")[ZKVM-22]) under these conditions. An agreed commitment remains subject to the request’s signature mode (#mreq("VCQ-REQ-20")).

- The effective hashes match. Version 5 of zkVM fixes SHA-256 (#link("../zksparql-zkvm-method/#sec-zkvm-hash")[ZKVM-34]).
- The zkVM entry names the `cfg` suite.
- The zkVM presentation uses hidden mode.
- The zkVM limits equal the capacities and `EVALUATION` above.
- The derived key tables match. It suffices that every trust requirement listing a key of the `cfg` type names `vcq:DataIntegrityRdfc`.
- The salt, ordered canonical documents and canonical proof configurations match.

*SD*

+ Return the following digest as `k` with the literal domain unchanged.

  ```
  H("sparq:selective-disclosure:v1" ‖ 0x00 ‖ salt
    ‖ for each credential of C: viewHash)
  ```

SD commits to ordered canonical view documents (#mreq("VCQ-STM-3")), excluding derived proofs, base-proof identities, JSON spelling and underlying credentials.
Identical visible graphs and salt give identical `k` across source credentials.

Absent collisions in @tab-security’s commitment hashes, `k` fixes ordered committed data, salt and, for FD, all key-table issuers, verification methods and key bytes #cite("ZKSPARQL-SECURITY").

== Prove <sec-disc-prove>

Step 12 of Create calls `Prove(request, entry, statement, witness)`. Release approval is not an input.
The witness consists of the salt and the disclosed credentials in `C`. For SD, these credentials are the outputs of `Derive`.

+ If either SD exception in @sec-disc-queries applies, raise `RESULT_NOT_PROVABLE_ERROR`.
+ Form the frame specified by #rref("DISC-11") with `h`, the credentials in any order and the salt.
+ Serialize the frame as UTF-8 JSON to obtain `proofBytes`.
+ Require `ok` from `Verify(request, entry, statement, proofBytes)`.
+ Return `proofBytes`.

== Verify <sec-disc-verify>

`Verify(request, entry, statement, proofBytes)` takes its keys from the stored request. It takes no verifier environment and reads neither the time nor local trust material.

#rid("DISC-18") Where `cfg` requires header binding, P MUST set every derived proof’s presentation header to the 32 bytes of `h`. V MUST reject mismatches.

#rid("DISC-22") `Verify` MUST read from `request` only values determined by the stored request’s canonical N-Quads.

+ Require `ok` from `Supports(request, entry)` and then from `EstablishKey(request, entry)`.
+ Enforce @tab-limits row 12 on `proofBytes`. Obtain `frameDigest`, `credentials` and `salt` from `Parse(proofBytes)`.
+ Resolve `policy` per @sec-disc-commit. Require every comparison below.

  #table(columns:(auto,1fr),
    [Value],[Required match],
    [`statement.request`],[`request` by digest],
    [`statement.entry`],[`entry` in `method`, `verificationKey` and `parameters`. Only this comparison equates absent `inProofHash` with explicit SHA-256 (#mreq("VCQ-HASH-2")). The request digest covers the entry as received.],
    [`frameDigest`],[`h`],
    [`statement.policy`],[Same entries as `policy`],
    [`statement.signatureMode`],[`disclosed`],
    [`statement.revealedRecords`],[Empty sequence],
    [`statement.resultKind`],[`ResultKind(request, entry, disclosed)`],
  )
+ Check @tab-limits row 1 and require a nonzero salt byte.
+ Run Build on `request`, `entry`, `policy`, `disclosed` and each credential’s JSON text with the profile in `cfg`. Obtain `C`, the dataset `D` and the ordered issuer records.
+ Check #rref("DISC-18") for each applicable derived proof.
+ Require `Commit(request, entry, policy, disclosed, C, salt)` to succeed and equal `statement.inputCommitment` bytewise.
+ Evaluate `request.query` over `D` per @sec-disc-queries with #rref("DISC-19") and #rref("DISC-23"). Require `statement.result` to equal the following `CanonicalResult` bytes.

  #table(columns:(auto,1fr),
    [FD ASK],[Use the canonical encoding of the returned boolean.],
    [FD SELECT],[Use the canonical sequence from #rref("DISC-5"). Assign result blank node labels at the first occurrence of each blank node.],
    [SD ASK],[Require the boolean `true` and use its canonical encoding.],
  )
+ Return `ok`.

== Parse <sec-disc-parsing>

Any failed test in `Parse(proofBytes)` fails `Verify`.

+ Parse all bytes as one UTF-8 JSON text under #mreq("VCQ-DOC-1") at every depth including credentials.
+ Require top-level and `dataset` objects with exactly the #rref("DISC-11") members.
+ Require `request_digest` and `dataset.salt` to be arrays of 32 numbers. Check the original tokens and ranges per #rref("DISC-11"). Decode the arrays in order into the byte strings `frameDigest` and `salt`, respectively.
+ Require a nonempty array of objects in `dataset.credentials` and call it `credentials`.
+ Return `frameDigest`, `credentials` and `salt`.

= Security considerations <sec-disc-security>
This section is non-normative.

== Trust assumptions <sec-disc-sec-trust>

Inferring that the issuer signed the data requires correctly listed keys, correct verification, EUF-CMA for issuer and proof-scoped keys, destruction of proof-scoped private keys after signing, BBS proof soundness where applicable and collision resistance for SHA-256 and the selected hash #cite("ZKSPARQL-SECURITY").

DA4 assumes correct software. DA5 assumes the cryptographic claims in @tab-security under their stated conditions. DA6 assumes conforming holder output and independent randomness for the salt and BBS proofs #cite("ZKSPARQL-SECURITY").

== Soundness and completeness <sec-disc-sec-soundness>

For each stored request and entry with one to four credentials, the probability of acceptance without a witness satisfying S1–S4 (#msec("sec-statement"), Definition 6) is zero under DA4 and, for `ecdsa-sd-2023`, DA2 (@tab-security, #mreq("VCQ-STM-1"), #cite("ZKSPARQL-SECURITY")).

Completeness assumes #mreq("VCQ-STM-2") and DA4. A witness meeting the configuration and limits yields an accepted proof outside the two SD exceptions (@sec-disc-queries, #cite("ZKSPARQL-SECURITY")).

== Binding and possession <sec-disc-sec-binding>

Binding a frame directly to one statement assumes DA4 and SHA-256 collision resistance for `h` (#mreq("VCQ-STM-4"), #mreq("VCQ-STM-6"), #cite("ZKSPARQL-SECURITY")).
Only BBS offers conditional evidence of post-request possession (@tab-declaration row 15, @tab-security code G).

== Security by configuration, classical and quantum <sec-disc-sec-table>

In @tab-security each pair gives classical then quantum assurance (#msec("sec-adversaries")). A comma requires both conditions. Ed, Ec, Sd and Bb also require H.

#compact[
#figure(table(columns:(1fr,auto,auto,auto,auto),
  table.header([Property],[`eddsa-rdfc-2022`],[`ecdsa-rdfc-2019`],[`ecdsa-sd-2023`],[`bbs-2023`]),
  [Issuer authenticity],[Ed/Q],[Ec/Q],[Sd/Q],[Bb/Q],
  [Witness on acceptance],[A/A],[A/A],[A/A],[A/A],
  [Answer over disclosed dataset],[R/R],[R/R],[R/R],[R/R],
  [`true` extends to whole credentials],[n/a],[n/a],[Sd,I/Q],[Bb,I/Q],
  [Statement binding],[B/Bq],[B/Bq],[B/Bq],[B/Bq],
  [Withheld N-Quad hiding],[n/a],[n/a],[W/Wq],[Z,W/Z,Wq],
  [Unlinkability],[L/L],[L/L],[L/L],[L/L],
  [Post-request possession],[N/N],[N/N],[N/N],[G/Q],
  [Single acceptance per challenge],[M/M],[M/M],[M/M],[M/M],
  [SHA-256 commitment binding],[H/Hq],[H/Hq],[H/Hq],[H/Hq],
  [SHA-256 commitment hiding],[C/Cq],[C/Cq],[C/Cq],[C/Cq],
  [Poseidon2 commitment binding],[P,H/Pq,Hq],[P,H/Pq,Hq],[P/Pq],[P/Pq],
  [Poseidon2 commitment hiding],[Cp/Cpq],[Cp/Cpq],[Cp/Cpq],[Cp/Cpq],
),caption:[Assurances for both hashes except where specified. View properties apply only to SD.]) <tab-security>
]

DL, CR and RF denote discrete logarithm hardness, collision resistance and random function assumptions (#msec("sec-premises")). DLE and MA1 concern Ed25519 applicability #cite("ZK-MERKLE-CRYPTOSUITE").

#table(columns:(auto,1fr),
  table.header([Code],[Conclusion and dependencies #cite("ZKSPARQL-SECURITY")]),
  [I],[Extension to whole credentials assumes an injective embedding of each view (DA1), distinct credentials under #rref("DISC-12") with one `ecdsa-sd-2023` base proof per issuer and graph (DA2), and admissible whole graphs with matching issuers (DA3).],
  [A],[See @sec-disc-sec-soundness.],
  [R],[Answer agreement assumes DA4 independently of signature hardness and DA2.],
  [B/Bq],[See @sec-disc-sec-binding with H/Hq respectively.],
  [Ed],[Strict Ed25519 unforgeability assumes DL-Ed25519, SHA-512 as a random oracle and the applicability of DLE and MA1 (DA5).],
  [Ec, Sd],[P-256 unforgeability assumes DL-P256 and the signing hypotheses for issuer and proof-scoped keys, with the entire SD suite assumed for Sd (DA5).],
  [Bb],[For the specified BBS suite, signature unforgeability and non-interactive proof soundness assume DL-BLS12 and DA5.],
  [Q],[Quantum key recovery defeats each indicated property.],
  [H/Hq, P/Pq],[The binding claims assume CR-SHA256 and CR-P2 respectively at the classical and quantum bounds in #msec("sec-premises").],
  [C/Cq, Cp/Cpq],[Computational hiding from parties without the proof assumes RF-SHA256 or RF-P2 respectively, the concrete Poseidon2 construction where applicable and a secret, independent, high-entropy salt even for agreed commitments (DA5, DA6).],
  [W/Wq],[Beyond the disclosures in @sec-disc-priv-learns, hiding assumes HMAC-SHA-256 pseudorandomness for observers with the presentation and public data but neither the base proof nor the label key, allowing quantum search for Wq.],
  [Z],[Non-interactive BBS proofs are assumed to hide undisclosed messages even from unbounded verifiers (DA5).],
  [L],[See @sec-disc-priv-link.],
  [N],[Recipients can reframe disclosures for compatible requests without evidence of post-request possession.],
  [G],[Given Bb, header binding and an unpredictable challenge, each BBS proof generator is assumed to have known a valid signature and its message scalars after request creation. The withheld messages, the serialized base proof and the frame assembler’s identity remain undetermined.],
  [M],[Enforcing at most one acceptance per challenge relies entirely on the main specification’s atomic challenge store (assumption STORE, #msec("sec-alg-accept"), #mreq("VCQ-ALG-13")).],
)

== Resource limits <sec-disc-sec-resources>

Both services bound the query at validation (#msec("sec-alg-validate")). The verifier checks `maxPresentationBytes` before parsing the method proof. Holder limits govern `Derive`, Create checks and `Verify` within `Prove` before Create tests `maxPresentationBytes` #cite("ZKSPARQL-SECURITY").

== Cryptographic agility and lifetime <sec-disc-sec-agility>

#table(columns:(auto,1fr),
  [Withdrawal],[Change to future requests],
  [Suite],[Omit the suite.],
  [Hash],[Choose the other hash in every entry.],
  [Configuration],[Choose the other hash in every entry for that suite.],
)
Post-quantum `mldsa44-sha256-merkle-2026` needs its own row and analysis (@tab-compat, d).

Recorded acceptance documents the earlier decision, but later verification under a recoverable signing key cannot establish origin #cite("ZKSPARQL-SECURITY").

= Privacy considerations <sec-disc-privacy>
This section is non-normative.

== What the verifier learns <sec-disc-priv-learns>

With listed keys, `disclosed` mode and either hash, verifiers see the credential count, salt and each verification method IRI.

#table(columns:(auto,1fr),
  [FD],[FD reveals every triple and issuer proof, including the signature and optional `created`.],
  [SD],[SD reveals each view and its derived proof, including the proof options and any `created` value. Mandatory and pointer-selected statements can extend beyond the query matches.],
  [`ecdsa-sd-2023`],[The proof reveals the base signature, proof-scoped public key, signatures on shown non-mandatory N-Quads, blank node labels and mandatory positions.],
  [`bbs-2023`],[The randomized proof exposes labels, shown positions and the presentation header. Proof length and disclosures reveal the signed N-Quad count. Shuffled labels can indicate the blank node count #cite("VC-DI-BBS").],
)

== Linkability <sec-disc-priv-link>

Under #mreq("VCQ-MTH-11") (#msec("sec-priv-correlation")), unlinkability requires every non-result observation to be request-determined (fixed by the request and configuration alone) or fresh (sampled anew per presentation from a stated distribution). All other observations are recurring and can identify credentials or holders.
All eight configurations are linkable even with fresh challenges, distinct request digests and randomized BBS proofs #cite("ZKSPARQL-SECURITY").

#table(columns:(auto,1fr),
  [Request-determined],[`requestDigest`, `request_digest` and BBS presentation headers all equal `h`. The request also fixes `proof.challenge`, `proof.domain`, `@context` (#mreq("VCQ-DOC-2")) and `type`. The `reuseMode` member appears exactly when requested and then equals `freshProof` (#mreq("VCQ-PRE-11")). Steps 3, 4 and 6 of Verify Answer Presentation and steps 3 and 6 of `Verify` enforce these rules. DA6 assumes fixed `proof.type` and `proof.proofPurpose` (#mreq("VCQ-PRE-1")).],
  [Choices],[Each of `proof.proofMethod` and `signatureMode` is request-determined when the request allows one option and recurring otherwise.],
  [Commitment],[For an agreed commitment, `inputCommitment` and `dataset.salt` recur and identify the agreed credentials. Otherwise the salt is fresh (#rref("DISC-15"), DA6) and the commitment remains recurring.],
  [Recurring],[Recurring observations include `dataset.credentials` with proofs, the credential count, the frame length, each proof value’s length, the designated key when the request lists several and the verification method IRIs. Issuers can vary IRIs per key (#mreq("VCQ-AUT-6")). The label key fixes the disclosed blank node labels per base proof.],
  [BBS exception],[Only `bbsProof` is fresh in a new derivation (DA6). Options, disclosures, labels, positions and counts recur. A held view binds one request, so a different request requires a fresh derivation.],
  [`result`],[The SD result `true` is request-determined (DA4). FD answers recur for the same data and query and can name a credential, subject or holder.],
)

Forwarding exposes all observations. Recurring credentials can link presentations. A link does not identify the presenter, and equal labels alone do not establish a common base proof #cite("ZKSPARQL-SECURITY").

== The holder's choices <sec-disc-priv-choices>

The holder service selects credentials unless a commitment was agreed. For SD it can compare eligible views and proof values (#msec("sec-method-selection")).
Consent under #mreq("VCQ-ALG-8") covers the salt and either whole credentials or views with their derived proofs.
A fixed rule using disclosed values can prevent subsequent credential ordering and JSON spelling from signaling extra information #cite("ZKSPARQL-SECURITY").

== Third parties <sec-disc-priv-third>

The holder-service operator sees credentials, proofs and whole derivation inputs. Verifiers see disclosed third-party claims.
`Verify` generates no issuer-observable network request #cite("ZKSPARQL-SECURITY").

#counter(heading).update(0)
#set heading(numbering:"A.",supplement:[Appendix])

= Test vectors <sec-disc-vectors>
This section is non-normative.

#cite("ZKSPARQL-IMPL") gives per-configuration plans, publication status (#mreq("VCQ-MTH-7")) and detailed assertions.

#figure(table(columns:(auto,1fr,2fr),
  [File],[Operation],[Coverage],
  [`vectors.rs`],[SD derived proofs],[Two published examples per suite verify. Changed components fail. BBS uses published headers.],
  [`vectors.rs`],[FD signatures],[Both suites verify over two hashes.],
  [`answers.rs`],[`Prove`, `Verify`],[The exchange succeeds in all four SHA-256 configurations. Verification fails when the inputs change.],
  [`answers.rs`],[`ecdsa-sd-2023` refusals],[The prover refuses unsupported constructs and queries false on views. Check Result rejects presented `false`.],
  [`answers.rs`],[P-256 FD Verify, Commit],[The published credential passes. Its commitment matches the zkVM commitment.],
),caption:[RDF tests in `proof-methods/answers/tests` at `93c687c`]) <tab-vectors>

= Implementation status <sec-disc-status>
This section is non-normative.

sparq tracks outstanding conformance tasks by requirement identifier #cite("ZKSPARQL-IMPL").

#figure(table(columns:(1fr,1fr),
  [Part],[Implementation],
  [Request, presentation, entry],[Local form],
  [Disclosed credentials],[N-Quads records, JSON-LD pending],
  [Disclosure frame],[As specified],
  [Configurations],[Four SHA-256 configurations],
  [In-proof hash],[SHA-256 only],
  [Graph names and labels],[Different labels],
  [Result comparison],[Canonical result pending],
),caption:[`proof-methods/answers`]) <tab-implementation>

= Requirement index <sec-disc-req-index>

#figure(table(columns:(auto,1fr,auto,auto),
  table.header([Identifier],[Subject],[Binds],[Section]),
  [#rref("DISC-1")],[Outputs and failures],[P],[@sec-disc-conformance],
  [#rref("DISC-2")],[Verify agreement],[V],[@sec-disc-conformance],
  [#rref("DISC-3")],[Algebra admission],[P,V],[@sec-disc-queries],
  [#rref("DISC-4")],[Result kind by method and mode],[P,V],[@sec-disc-queries],
  [#rref("DISC-5")],[FD SELECT order and ties],[P,V],[@sec-disc-queries],
  [#rref("DISC-8")],[Empty verification key],[E],[@sec-disc-entry],
  [#rref("DISC-9")],[Parameters, suite and hash],[E],[@sec-disc-entry],
  [#rref("DISC-10")],[Limits and reference run],[P,V],[@sec-disc-entry],
  [#rref("DISC-11")],[Frame encoding],[MP],[@sec-disc-proof],
  [#rref("DISC-12")],[Possible common base proof],[P,V],[@sec-disc-order],
  [#rref("DISC-13")],[Per-graph labels],[P,V],[@sec-disc-names],
  [#rref("DISC-15")],[Agreed or random salt],[P],[@sec-disc-commit],
  [#rref("DISC-17")],[Issuer record, BBS option and FD signed message],[P,V],[@sec-disc-order],
  [#rref("DISC-18")],[Request digest as presentation header],[P,V],[@sec-disc-verify],
  [#rref("DISC-19")],[Implicit timezone],[P,V],[@sec-disc-queries],
  [#rref("DISC-20")],[Digest functions],[P,V],[@sec-disc-hash],
  [#rref("DISC-21")],[Imported algorithms],[P,V],[@sec-disc-readings],
  [#rref("DISC-22")],[Canonical request inputs],[V],[@sec-disc-verify],
  [#rref("DISC-23")],[Per-operator count],[P,V],[@sec-disc-entry],
),caption:[Requirements by conformance class (@sec-disc-conformance)]) <tab-index>

The retired identifiers DISC-6 and DISC-7 (ZDM-31) and DISC-14 (ZDM-28) remain reserved. DISC-16 also remains reserved after its rule moved to #msec("sec-profile-sd").

= Revision history <sec-disc-revisions>
This section is non-normative.

The first standalone draft appeared on 14 December 2026. On 16 December 2026 `v2` replaced `urn:sparq:vcq:method:full-disclosure:v1` and `urn:sparq:vcq:method:selective-disclosure:v1` because verifier checks changed (#mreq("VCQ-MTH-1"), @tab-limits rows 12–13, #rref("DISC-21")–#rref("DISC-23")).

Decisions cover reference counts (#rref("DISC-10")), #mreq("VCQ-ANS-7") and SD exceptions (@sec-disc-queries), #enc("ENC-13"), contexts (@tab-declaration row 8a), vectors (@sec-disc-vectors), columns (@tab-compat e), DA1–DA6 (@sec-disc-security), #mreq("VCQ-MTH-11") (@sec-disc-priv-link) and @tab-security.

#set heading(numbering:none)

= References <sec-disc-refs>

== Normative references <sec-disc-refs-normative>

#references((
  ("CFRG-BBS", [
    T. Looker, V. Kalos, A. Whitehead, M. Lodder and G. M. Bernstein.
    #link("https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/15/")[_The BBS Signature Scheme_].
    IRTF Crypto Forum Research Group, Internet-Draft `draft-irtf-cfrg-bbs-signatures-15`.
    Work in progress.
  ]),
  ("FIPS180-4", [
    National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.180-4")[_Secure Hash Standard (SHS)_].
    Federal Information Processing Standards Publication 180-4, August 2015.
  ]),
  ("FIPS186-5", [
    National Institute of Standards and Technology.
    #link("https://doi.org/10.6028/NIST.FIPS.186-5")[_Digital Signature Standard (DSS)_].
    Federal Information Processing Standards Publication 186-5, February 2023.
  ]),
  ("JSON-LD11-API", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2020/REC-json-ld11-api-20200716/")[_JSON-LD 1.1 Processing Algorithms and API_].
    W3C Recommendation, 16 July 2020.
  ]),
  ("RDF-CANON", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2024/REC-rdf-canon-20240521/")[_RDF Dataset Canonicalization_].
    W3C Recommendation, 21 May 2024.
  ]),
  ("RFC2119", [
    S. Bradner. #link("https://www.rfc-editor.org/rfc/rfc2119")[_Key words for use in RFCs to Indicate Requirement Levels_].
    IETF, BCP 14, RFC 2119, March 1997.
  ]),
  ("RFC6901", [
    P. Bryan, K. Zyp and M. Nottingham.
    #link("https://www.rfc-editor.org/rfc/rfc6901")[_JavaScript Object Notation (JSON) Pointer_].
    IETF, RFC 6901, April 2013.
  ]),
  ("RFC8032", [
    S. Josefsson and I. Liusvaara.
    #link("https://www.rfc-editor.org/rfc/rfc8032")[_Edwards-Curve Digital Signature Algorithm (EdDSA)_].
    IRTF, RFC 8032, January 2017.
  ]),
  ("RFC8174", [
    B. Leiba. #link("https://www.rfc-editor.org/rfc/rfc8174")[_Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words_].
    IETF, BCP 14, RFC 8174, May 2017.
  ]),
  ("RFC8259", [
    T. Bray, editor.
    #link("https://www.rfc-editor.org/rfc/rfc8259")[_The JavaScript Object Notation (JSON) Data Interchange Format_].
    IETF, STD 90, RFC 8259, December 2017.
  ]),
  ("SPARQL12-QUERY", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2026/WD-sparql12-query-20261008/")[_SPARQL 1.2 Query Language_].
    W3C Working Draft, 8 October 2026.
  ]),
  ("VC-DI-BBS", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/")[_Data Integrity BBS Cryptosuites v1.0_].
    W3C Candidate Recommendation Draft, 10 September 2026.
  ]),
  ("VC-DI-ECDSA", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/")[_Data Integrity ECDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.
  ]),
  ("VC-DI-EDDSA", [
    World Wide Web Consortium.
    #link("https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/")[_Data Integrity EdDSA Cryptosuites v1.0_].
    W3C Recommendation, 15 May 2025.
  ]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026. Published on
    this site as `zk-term-encodings`.
    #link("../zk-term-encodings/")[../zk-term-encodings/]]),
  ("ZKSPARQL-ANSWERS", [
    sparq project. _SPARQL Query Answers over Verifiable Credentials_.
    Unofficial Proposal Draft, 14 December 2026. Published on this site as `zksparql-answers`.
  ]),
  ("ZKSPARQL-ZKVM", [
    sparq project. _zkVM Proof Method for SPARQL Query Answers_, the proof method
    `urn:sparq:vcq:method:risc0-authenticated-rdf:v5`.
    Unofficial Proposal Draft. Published on this site as `zksparql-zkvm-method`.
  ]),
))

== Informative references <sec-disc-refs-informative>
This section is non-normative.

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL Specifications]. Informative. `zksparql-security`.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: A Faster
    Version of the Poseidon Hash Function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #link("../zk-columnar-credentials/")[#emph[Columnar
    Credentials for Zero-Knowledge Proofs over RDF]]. Unofficial Proposal Draft, 16 December 2026.
    Published on this site as `zk-columnar-credentials`.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 2026. Published on this site as
    `zksparql-implementation-report`.
    #link("../zksparql-implementation-report/")[../zksparql-implementation-report/]]),

))
