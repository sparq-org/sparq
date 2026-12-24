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

  Two proof methods answer #cite("ZKSPARQL-ANSWERS") requests that list issuer keys.
  In this draft, full disclosure (`eddsa-rdfc-2022`, `ecdsa-rdfc-2019`) delivers whole credentials and proves exact ASK or SELECT answers. The holder and verifier can agree on the dataset in advance.
  Selective disclosure (`ecdsa-sd-2023`, `bbs-2023`) delivers mandatory and selected statements and establishes `true` for positive ASK queries.
  Classical and quantum assurances depend on the cryptosuite and hash.
]

#sotd()
This section is non-normative.

#cite("ZKSPARQL-ANSWERS") is the main specification. Both methods have an unaudited research prototype in sparq’s `proof-methods/answers` (@sec-disc-status, #cite("ZKSPARQL-IMPL")).

= Introduction <sec-disc-intro>

== Overview <sec-disc-overview>
This section is non-normative.

In a #dfn[disclosure proof method], `Verify` checks issuer proofs, builds the dataset and evaluates the query (@sec-disc-verify, #msec("sec-statement")). Full disclosure (FD) can establish the absence of matches in the selected credentials. Selective disclosure (SD) uses secured views.

== Terminology <sec-disc-terminology>

Both methods use the main specification’s prefixes and terms (#msec("sec-terminology")), credential graphs (#msec("sec-conversion")) and canonical results (#msec("sec-canonical-result")).
A proof method #dfn[entry] (#msec("sec-entries")) selects a method by IRI (@tab-declaration). Here `h` denotes the request digest and `k` the dataset commitment. A #dfn[JSON pointer] locates a JSON value #cite("RFC6901").

A #dfn[suite row] specifies the method IRI, issuance profile, cryptosuite identifier, issuer key type and method inputs (@tab-suites).
A #dfn[configuration] (`cfg`) pairs the row selected by `entry.parameters.suite` with an independently chosen effective hash (@sec-disc-hash). Four rows and two hashes yield eight configurations. Each entry uses one configuration for all credentials.

A #dfn[disclosed credential] is a whole credential or secured view with its `proof` in the method proof.

#table(columns:(1fr,1fr,1.2fr),
  [Form],[Source],[SHA-256 digest],
  [#dfn[Canonical document]],[Credential graph],[#dfn[Document hash] (`documentHash`)],
  [#dfn[Canonical proof configuration]],[Proof options canonicalized by the suite],[#dfn[Proof-configuration hash] (`proofConfigurationHash`)],
)

Both forms are canonical N-Quads in UTF-8 with RDFC-1.0 blank node labels (#dfn[canonical labels], #cite("RDF-CANON")).
The #dfn[view hash] (`viewHash`) is the effective hash of a view’s canonical document.

In SD a base proof (#mreq("VCQ-ISS-1")) secures a whole credential. Its mandatory pointers select the #dfn[mandatory N-Quads] in every view.
Add Derived Proof (@sec-disc-derive) combines these with N-Quads selected by the holder service’s JSON pointers. The resulting #dfn[derived credential] carries a #dfn[derived proof] showing that the issuer authenticated the disclosed N-Quads.
The base proof gives the holder a secret #dfn[label key]. The suite uses this key with a hash-based message authentication code (HMAC) to label blank nodes in views.
Where defined, a #dfn[base-proof identity] lets verifiers recognize derivations of the same base proof.

For `ecdsa-sd-2023`, the issuer generates a P-256 #dfn[proof-scoped key pair] per base proof #cite("FIPS186-5") #cite("VC-DI-ECDSA"). The private key signs each non-mandatory N-Quad. The base proof and every derived proof carry the #dfn[proof-scoped public key] (`proofScopedPublicKey`). #rref("DISC-21") specifies what the issuer’s #dfn[base signature] covers.

For `bbs-2023`, the issuer signs a sequence of messages, one per non-mandatory N-Quad, together with the #dfn[BBS header] (`bbsHeader`). The header concatenates `proofConfigurationHash` and the hash of the mandatory N-Quads.
Signature points belong to G1 and public keys to G2. Both groups have the same prime order.
Before proving, the generator maps each message to a #dfn[message scalar], an integer modulo that order (#cite("CFRG-BBS") §3.5.3).
The #dfn[BBS proof] (`bbsProof`) shows knowledge of the signature and scalars while revealing selected messages.

Derivation binds the BBS proof to the #dfn[presentation header] bytes (`presentationHeader`). The #dfn[proof value header] comprises the first three decoded `proofValue` bytes. Baseline BBS uses `d9 5d 02` for base proofs and `d9 5d 03` for derived proofs (#cite("VC-DI-BBS") Tables 2 and 4).

The FD #dfn[key table] includes all keys of the `cfg` type from trust requirements naming its profile. It contains one tuple (issuer, verification method IRI, public key) per verification method IRI (#mreq("VCQ-AUT-6")), sorted by ascending UTF-8 bytes of that IRI.

In byte layouts, `a ∥ b` concatenates byte strings. The function `u32le(n)` encodes an unsigned integer in four bytes, least significant first. Quoted strings denote ASCII bytes and `0x00` denotes one zero byte. Byte strings sort lexicographically by unsigned byte, with a proper prefix first.

== Conformance <sec-disc-conformance>

All material is normative except the abstract, document status, non-normative sections, examples, notes and explicitly informative cells.
Only uppercase MUST carries the force defined in BCP 14 #cite("RFC2119") #cite("RFC8174"). Each requirement starts with `[DISC-<n>]`. Each MUST governs its paragraph and the rules and data it incorporates.
For each method IRI and configuration, conformance requires the class condition below and all applicable requirements in @tab-index (#mreq("VCQ-MTH-9")).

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
  [#decl("1")],[Method IRI],both[FD `urn:sparq:vcq:method:full-disclosure:v3` \
    SD `urn:sparq:vcq:method:selective-disclosure:v3`],
  [#decl("2")],[Proof],[`Verify` recomputes the statement from whole credentials and a salt.],[The proof carries derived credentials and a salt.],
  [#decl("3")],[Verifier],both[Anyone with the stored request, the statement, the method proof and the fixed context copies],
  [#decl("4")],[Queries],both[For SPARQL 1.2 (@sec-disc-queries), FD declares no exclusions and SD declares two (#mreq("VCQ-ANS-6")). #mreq("VCQ-ANS-7") governs datatypes and value spaces.],
  [#decl("5")],[Result],[Exact answer for the registered FD rows],[Contained result, ASK `true`],
  [#decl("6")],[Trust],both[@sec-disc-sec-trust and @tab-security],
  [#decl("7")],[Disclosure],both[FD reveals whole credentials and SD reveals views with derived proofs. Both reveal the salt (@sec-disc-priv-learns, @sec-disc-priv-link).],
  [#decl("8a")],[Compatibility],both[For all supported rows in @tab-compat, the context loader (#msec("sec-issuance-model")) uses only #mreq("VCQ-DOC-3") protocol copies. Obtain Credential Graph refuses credentials naming other contexts anywhere. Adding a copy requires a new method IRI.],
  [#decl("8b")],[Dataset \ (@sec-disc-order, @sec-disc-names)],[Whole credentials by ascending document hash],[At most one view per base proof, by ascending view hash],
  [#decl("8c")],[Policy and mode],[Listed keys, `revealed`],[Listed keys, `revealed` for `ecdsa-sd-2023` and `hidden` for `bbs-2023` (@sec-disc-supports)],
  [#decl("8d")],[Credential checks],both[`Supports` fails if the request includes any credential check (@sec-disc-supports).],
  [#decl("8e")],[Request limits],both[@tab-limits fixes the limits for this version.],
  [#decl("9")],[Entry],both[@sec-disc-entry, checked by @sec-disc-establish],
  [#decl("10")],[Fixed choices],[#rref("DISC-5"), #rref("DISC-19")],[#rref("DISC-19")],
  [#decl("11")],[Public inputs],both[Steps 3, 7 and 8 of `Verify` (@sec-disc-verify) bind the public inputs (@sec-disc-sec-binding).],
  [#decl("12")],[Commitment],both[@sec-disc-commit with the effective hash],
  [#decl("13")],[`proofValue`],both[@sec-disc-proof within @tab-limits row 12],
  [#decl("14")],[Issuance link],both[Recomputation, with direct signature checks in revealed mode (@sec-disc-suites)],
  [#decl("15")],[Post-request possession],both[The frame assembler is unknown. Only `bbs-2023` hides the issuer signature. Under the conditions in @tab-security code G, each BBS proof generator for `h` is assumed to have known that signature and its message scalars.],
  [#decl("16")],[Entry point],both[Only `Verify` with the stored request (@sec-disc-verify, @sec-disc-status)],
  [#decl("17")],[Soundness, completeness],both[@sec-disc-sec-soundness],
  [#decl("18")],[Before expensive work],both[@tab-limits and @sec-disc-sec-resources],
  [—],[Test vectors],both[@sec-disc-vectors],
),caption:[Method declaration]) <tab-declaration>

== Configurations <sec-disc-configurations>

#compact[
#figure(table(columns:(auto,auto,1fr,1fr),
  table.header([`suite` (cryptosuite identifier)],[Method],[Profile and issuer Multikey],[Method inputs]),
  [`eddsa-rdfc-2022` \
    #cite("VC-DI-EDDSA")],[FD],[`vcq:DataIntegrityRdfc` Ed25519 `z6Mk…`],[32-byte public key and zkVM policy string 0 (#link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15])],
  [`ecdsa-rdfc-2019` \
    #cite("VC-DI-ECDSA")],[FD],[`vcq:DataIntegrityRdfc` P-256 `zDna…`],[33-byte compressed point and zkVM policy string 2 (#link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15])],
  [`ecdsa-sd-2023` \
    #cite("VC-DI-ECDSA")],[SD],[`vcq:DataIntegritySd` P-256 `zDna…`],[The derived proof’s `proofScopedPublicKey` (`0x80 0x24` followed by the 33-byte compressed point) identifies the base proof. The proof lacks request binding.],
  [`bbs-2023` \
    #cite("VC-DI-BBS")],[SD],[`vcq:DataIntegritySd` BLS12-381 G2 header `0xeb01`],[This row supports only the baseline feature option with the BLS12-381-SHA-256 ciphersuite #cite("CFRG-BBS"). Without a base-proof identity, #rref("DISC-12") permits one credential per issuer. The presentation header binds `h` (#rref("DISC-18")).],
),caption:[Registered v3 suites with FD `whole` coverage (#mreq("VCQ-DAT-4")) and SD `view` coverage (#mreq("VCQ-ANS-3")). See @tab-compat for local v1 support.]) <tab-suites>
]

A registration adds a complete row with a new `suite` value to @tab-suites. It gives an assurance level under #mreq("VCQ-MTH-6") for each applicable property.

+ Signatures resist forgery under a chosen-message attack (EUF-CMA, #msec("sec-premises")).
+ A proof verifies only under its own suite row.
+ For SD, one base proof authenticates all N-Quads of a verified view together.
+ For SD, all derivations of a base proof share a base-proof identity or the row limits each issuer to one credential.

For each hash and property in @tab-security, registration gives the assessment, grounds and assurance for each adversary. Claims cover only registered configurations.

== In-proof hash <sec-disc-hash>

The registered `inProofHash` identifiers in @tab-parameters select functions from byte strings to 32-byte digests (#msec("sec-in-proof-hash")). Admit Proof Method Entry refuses unregistered values (#mreq("VCQ-HASH-3")).
The #dfn[effective hash] denotes the entry’s effective in-proof hash (#mreq("VCQ-HASH-2")).

#rid("DISC-20") P and V MUST apply the effective hash to unchanged input bytes for exactly `k`, FD `policyDigest` (@sec-disc-commit) and SD `viewHash`. Every other digest retains its specified function. SHA-256 applies to `documentHash`, `proofConfigurationHash`, `h` and other main specification digests (#mreq("VCQ-DOC-9")). Each suite retains its internal hashes. Steps 3, 5 and 7 of `Verify` bind the choice.

== Supported queries and results <sec-disc-queries>

The #dfn[method translation] is the normalized translation of Definition 5 (#msec("sec-answers")), except that it retains `ContextSolution` inside `EXISTS` and `NOT EXISTS`.
`ContextSolution` starts each SPARQL 1.2 group with one mapping containing contextual bindings inside these forms and no bindings elsewhere.
@tab-grammar names algebra expressions by their source syntax. Paths translating to triple patterns count as triple patterns.

#rid("DISC-3") P and V MUST test the method translation against the applicable column of @tab-grammar and, for SD, the grammar and rules for #dfn[certainly bound variables] (`cb`) below. `Supports` fails on any violation.

#figure(table(columns:(auto,1fr,1fr),
  [Syntax],[FD `credentialGraphs`],[SD `positiveDisclosed`],
  [Query],[ASK or SELECT with a variable list or `*`],[ASK],
  [Triple patterns],both[IRIs, literals, blank nodes, variables],
  [Patterns],[Basic graph patterns (BGPs), groups, UNION, GRAPH (IRI or variable), FILTER, MINUS and subqueries of this SELECT form],[BGPs, groups, UNION, GRAPH (IRI or variable), FILTER on certainly bound variables],
  [Filter expressions],[SD expressions plus EXISTS and NOT EXISTS over FD patterns],[Variables, IRIs, literals, `= != < > <= >= && || !`],
  [Modifiers],[Projection, optional SELECT DISTINCT],[None],
),caption:[Admitted SPARQL 1.2 syntax #cite("SPARQL12-QUERY")]) <tab-grammar>

An SD pattern `P` has exactly one of the forms below. Here `P1` and `P2` are SD patterns, `t` is an IRI or variable and `vars(e)` is the set of variables in the SD filter expression `e`.

#table(columns:(auto,1fr),
  [SD pattern `P`],[Certainly bound variables `cb(P)`],
  [`BGP`],[Exactly the variables in the triple patterns],
  [`Join(P1,P2)`],[The union of `cb(P1)` and `cb(P2)`],
  [`Union(P1,P2)`],[The intersection of `cb(P1)` and `cb(P2)`],
  [`Graph(t,P1)`],[`cb(P1)` with `t` added if it is a variable],
  [`Filter(e,P1)`],[`cb(P1)`. The filter is allowed exactly when `vars(e) ⊆ cb(P1)`.],
)

Every solution of `P` binds every variable in `cb(P)`. SD patterns belong to the monotone fragment of Definition 5. An SD ASK query true on the views stays true in every containing dataset, even with filters (#msec("sec-lemma-proof"), #cite("ZKSPARQL-SECURITY")).

Evaluate every admitted query under simple entailment (#mreq("VCQ-REQ-4")) and Definition 2 (#msec("sec-answers")). Triple patterns admit any literal datatype. #mreq("VCQ-ANS-7") governs comparisons. `GRAPH ?g` ranges over credential graphs and `vcq:verifiedIssuers` (#mreq("VCQ-DAT-1")).

#rid("DISC-19") P and V MUST apply the implicit timezone of Definition 2 to every date and time comparison.

#rid("DISC-4") In P and V, `ResultKind` MUST return the method’s result kind from row 5 of @tab-declaration for the mode assigned to the suite in @tab-compat and signal failure otherwise.

#rid("DISC-5") P and V MUST put FD SELECT solutions in canonical row order (#msec("sec-canonical-result")). Rows still tied differ only in blank nodes. At the first differing cell in `vars` order, compare the blank nodes’ dataset labels by Unicode code point (@sec-disc-names, #rref("DISC-13")). Each dataset yields one canonical encoding.

SD declares two exclusions with the query-case scope of #mreq("VCQ-ANS-6"). Each applies to every evaluation of a witness or to none. #mreq("VCQ-STM-2") requires one step of Create Answer Presentation (Create, #msec("sec-alg-create")) per exclusion.

+ At step 6 of Create, `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR` for a pair violating #rref("DISC-12").
+ At step 8, Create raises `RESULT_NOT_PROVABLE_ERROR` before consent if a required presentation header differs from `h`. The same error applies there to SD answers other than `true` (#mreq("VCQ-ANS-2")).

A direct call to `Prove` tests both exclusions at step 1.

== Compatibility, issuance link and credential checks <sec-disc-suites>

The first five columns of @tab-compat describe the draft. The remaining columns are informative.

#note[At `4b18f3d58`, each suite and variant identifies an exported entry point in `proof-methods/answers` (Table 9 of #cite("ZKSPARQL-IMPL")). Full and Selective denote the internal variants `Reevaluation::Full` and `Reevaluation::Selective`. Both use listed keys. The prototype predates the mode assignments in @tab-compat. The #link("https://w3id.org/sparq/vcq/vectors/index.json")[vector index] lists the v3 set as unpublished. See @sec-disc-vectors for repository fixtures.]

#compact[
#let span(n,body) = table.cell(rowspan:n,body)
#let unsupported = ([No],[—],[—])
#let unavailable = ([—],[—],[—],[—])
#let registered(method, mode) = (method,[Listed],mode)
#figure(table(columns:(auto,1fr,auto,auto,auto,auto,auto,auto,auto),inset:2pt,
  table.header([Profile],[Identifier and key],[v3],[Policy],[Mode],[Local entry \ by variant],[sparq v1],[Vectors],[Fixtures]),
  span(3,[`vcq:DataIntegrityRdfc`]),[`eddsa-rdfc-2022` Ed25519],..registered([FD],[`revealed`]),[Full],[Exact],[Pending],[Local],
  [`ecdsa-rdfc-2019` P-256],..registered([FD],[`revealed`]),[Full],[Exact],[Pending],[Published],
  [`ecdsa-rdfc-2019` P-384 (a)],..unsupported,..unavailable,
  [`vcq:DataIntegrityJcs`],[`eddsa-jcs-2022` (b)],..unsupported,..unavailable,
  [Local RDFC],[`mldsa44-rdfc-2024` (f)],..unsupported,[Full],[Exact],[—],[Local],
  span(2,[`vcq:DataIntegritySd`]),[`ecdsa-sd-2023` P-256 (g)],..registered([SD],[`revealed`]),[Full \ Selective],[Contained \ Contained],[Pending],[Local \ Published],
  [`bbs-2023` baseline (g)],..registered([SD],[`hidden`]),[Full \ Selective],[Exact \ Contained],[Pending],[Local \ Published],
  span(3,[`vcq:JoseCose` (c)]),[`EdDSA`],..unsupported,..unavailable,
  [`ES256` (`vc+jwt`)],..unsupported,[Full],[Exact],[—],[Local],
  [`ES384`],..unsupported,..unavailable,
  span(6,[`vcq:MerkleRoot` (d)]),[`eddsa-sha256-merkle-2026`],..unsupported,[Full],[Exact],[—],[Local],
  [`eddsa-sha256-merkle-salted-2026`],..unsupported,..unavailable,
  [`schnorr-poseidon2-merkle-2026`],..unsupported,..unavailable,
  [`lms-poseidon2-merkle-2026`],..unsupported,..unavailable,
  [`mldsa44-sha256-merkle-2026`],..unsupported,..unavailable,
  [`schnorr-poseidon2-merkle-pos-2026`],..unsupported,..unavailable,
  [`vcq:Columns` (e)],[`schnorr-poseidon2-columns-v3`, `mldsa44-registry-columns-v1`],..unsupported,..unavailable,
),caption:[Compatibility (#mreq("VCQ-MTH-8")). Read paired variants, results and fixtures in order. Dashes mean inapplicable.]) <tab-compat>
]

#table(columns:(auto,1fr),
  [Case],[Conditions for support],
  [(a)],[P-384 needs an FD row for two signed SHA-384 digests and a 49-byte key.],
  [(b)],[Both signed hashes cover JSON Canonicalization Scheme (JCS) forms. FD needs a row specifying its own tag, the signed JCS inputs, their binding to the converted graph and the ordering and commitment hashes.],
  [(c)],[FD needs a row that commits to the JOSE or COSE signing input for each algorithm and envelope.],
  [(d)],[FD needs a row that hashes the signed salted message into the commitment. The Merkle profile has `whole` coverage #cite("ZK-MERKLE-CRYPTOSUITE"). SD needs a new profile or coverage extension defining a derived view and its coverage. Only `schnorr-poseidon2-merkle-pos-2026` supports path openings (#mrk("MRK-54"), #mrk("MRK-56")). The other five need a new member supporting partial openings (#mrk("MRK-57")).],
  [(e)],[FD needs a columnar row specifying its own tag, the key encoding of the suite (Baby Jubjub, or ML-DSA-44 with a registry state for `mldsa44-registry-columns-v1`, #link("../zksparql-exact-pq-method/#req-pqx-12")[PQX-12]) and a commitment hashing the signed columnar message. SD needs a profile defining authenticated views and their coverage #cite("ZK-COLUMNAR-CREDENTIALS").],
  [(f)],[ML-DSA-44 needs an issuance profile and an FD row defining key encoding, verification and commitment inputs.],
  [(g)],[Each FD row needs whole-credential coverage and exact results.],
)

`Verify` establishes the issuance link (#mreq("VCQ-ISS-4")) by recomputation through Build Input Dataset (Build, #msec("sec-alg-dataset")). Build runs Obtain Credential Graph with authorized keys for every disclosed credential and assembles the returned graphs. For FD and `ecdsa-sd-2023`, Obtain verifies the issuer signature in the method proof (#mreq("VCQ-MOD-2")). For BBS it verifies a proof of knowledge of that signature. Both methods omit `revealedSignature`.

Queries can read signed status, validity periods and holder identifiers. The verifier separately checks revocation, validity at the relevant time and whether the presenter is the subject (#msec("sec-profile-establishes")).

== Proof method entry <sec-disc-entry>

#rid("DISC-8") For either method IRI in @tab-declaration, `entry.verificationKey` MUST be the empty byte string, whose multibase encoding is `u`.

#rid("DISC-9") `entry.parameters` MUST be a JSON object with exactly the five required members of @tab-parameters and, optionally, `inProofHash`, each with a value listed there. The `suite` member names a row in @tab-suites for the entry’s method.

#figure(table(columns:(auto,1fr,1fr,1fr),
  [Member],[FD],[SD],[Meaning],
  [`disclosure`],[`"credentials"`],[`"matchingStatements"`],[Whole or mandatory plus selected],
  [`inProofHash`],both[`"urn:sparq:vcq:hash:sha-256"` or `"urn:sparq:vcq:hash:poseidon2-bn254"`],[SHA-256 #cite("FIPS180-4") or Poseidon2 over BN254 #cite("POSEIDON2"), respectively],
  [`mode`],[`"revealed"`],[`"revealed"` for `ecdsa-sd-2023`, `"hidden"` for `bbs-2023`],[Signature mode for `suite`],
  [`parameters`],both[`{}`],[Fixed limits],
  [`profile`],[`"credentialGraphs"`],[`"positiveDisclosed"`],[@tab-grammar column],
  [`suite`],[FD suite string],[SD suite string],[@tab-suites identifier],
),caption:[v3 entry parameters. For the local v1 offer see @sec-disc-status.]) <tab-parameters>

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

A #dfn[reference run] uses the #dfn[reference labeling] assigned by `toRdf` to blank nodes during JSON-LD conversion. Apply #cite("JSON-LD11-API") §9.1 with the conversion options (Convert Payload step 2 for credentials, #msec("sec-conversion")) and these changes.

+ In step 2 of `toRdf`, expand with `ordered` set to `true`.
+ In Node Map Generation (§7.2.2), visit keys in ascending code point order in the reverse map of step 6.9.3 and every other map whose traversal can issue an identifier.
+ Traverse arrays in array order.
+ Use Generate Blank Node Identifier (§7.4) for all blank nodes, including anonymous and list nodes. Append a decimal counter to `_:b`. Node Map Generation and List to RDF Conversion (§8.3) share the counter. Start at zero per conversion and increment once per identifier issued.

#rid("DISC-10") P MUST refuse and V MUST reject inputs outside the applicable limits in @tab-limits. For rows 10–11, use the reference run. Sort the keys of the blank node to quads map (#cite("RDF-CANON") §4.4.3 step 3) and the blank node list in Hash N-Degree Quads step 5.4 by ascending identifier code points. Enumerate permutations lexicographically by position. If either limit would be exceeded, stop the reference run and fail the initiating Obtain Credential Graph step regardless of internal labels or traversal.

#rid("DISC-23") P and V MUST enforce row 13 on each algebra operator in the method translation (#cite("SPARQL12-QUERY") §§18.3, 18.4, 18.6). Count each operator’s defined output multiset or sequence with multiplicity over complete operand outputs before optimization or early exit. Include ASK patterns and operands of projection and DISTINCT. Inside EXISTS or NOT EXISTS, count separately for each solution for which the expression is evaluated. Any excess triggers a limit failure. An implementation using another evaluation plan MUST fail for this limit on exactly the same inputs.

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

#rid("DISC-11") Before multibase encoding as `proofValue`, a method proof MUST be one UTF-8 JSON text #cite("RFC8259") encoding a #dfn[disclosure frame]. This object contains exactly `request_digest` and `dataset`. The `dataset` object contains exactly `credentials` and `salt`. The arrays `request_digest` and `salt` encode `h` and the salt respectively as 32 numbers in byte order. Each number uses only decimal digits and lies in 0–255. The `credentials` member is a nonempty array of objects with the selected suite’s `proof`. FD supplies whole credentials and SD supplies derived credentials.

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
+ Require the listed-keys form of issuer policy and the suite’s mode (@tab-compat) in `signatureMode`. Require `entry.parameters.mode` to equal that mode.
+ Require a trust requirement naming the profile in `cfg` and listing a key of its type. Require `request.cryptosuite` to include the identifier in `cfg`.
+ For FD, enforce rows 2–3 of @tab-limits and require every key in the FD key table to pass the key checks in #msec("sec-profile-rdfc").
+ Apply #rref("DISC-3"). Fail if `maxPresentationBytes` is zero or if an ASK query has a `maxResultSize` of zero.
+ For SD, fail if `request.inputCommitment` is present (#mreq("VCQ-ANS-3")).
+ Return `ok`.

== ResultKind <sec-disc-resultkind>

Method selection and result checking call `ResultKind(request, entry, mode)`.

+ If `mode` matches the suite’s mode in @tab-compat, return the #rref("DISC-4") kind for `entry.method`.
+ Fail.

== EstablishKey <sec-disc-establish>

Admission and verification call `EstablishKey(request, entry)`.

+ Fail if `entry.verificationKey` contains any bytes.
+ Fail if `entry.parameters` violates #rref("DISC-9").
+ Return `ok`.

== Derive <sec-disc-derive>

Before Build, step 6 of Create calls `Derive(request, entry, mode, policy, credential, plan)` for each selected SD credential.
Create supplies the authorization set `policy` at step 5. The `credential`, its profile and the issuer key come from Create’s `held` input. Both suites accept a credential with a base proof or a held view selected whole.
The optional `plan` lists JSON pointers for each selected credential with a base proof. The holder service fixes it at step 4 of Create without candidate search. Planning cannot fail, so step 6 of Create raises no `RESULT_NOT_PROVABLE_ERROR`. At that step `Derive` validates the plan and `Order` checks distinctness.

+ Require `mode` to match the suite’s mode in @tab-compat. Require exactly one proof, base or derived, from the `cfg` suite. For BBS, require a `baseline` proof value header.
+ For a base proof, use the credential’s JSON pointers from `plan`. Without a plan, let the holder service choose them.
  Run the suite’s Add Derived Proof (#cite("VC-DI-ECDSA") or #cite("VC-DI-BBS")). Supply `credential` minus `proof` as the document, the base proof as the proof, the list as the selective pointers and the context loader as the document loader.
  Convert to RDF per #msec("sec-profile-rdfc") step 3.
  For BBS, set `featureOption` to `"baseline"`. Where `cfg` requires header binding, supply `h` as `presentationHeader` (#rref("DISC-18")).
  Require success and replace the credential with the derived credential.
+ Run Obtain Credential Graph (#msec("sec-profile-sd")) with the profile in `cfg`, the credential’s JSON text and a function `keyFor` that maps each verification method IRI to its key in `policy`. Require success.
+ Return the credential, preserving held views unchanged.

== Readings of the imported algorithms <sec-disc-readings>

#rid("DISC-21") P and V MUST apply the following readings. For baseline `bbs-2023`, use the derived-proof format of #cite("VC-DI-BBS") (10 September 2026) and the operations of #cite("CFRG-BBS") draft 15.

- For `ecdsa-sd-2023`, apply #msec("sec-profile-sd") step 2. The base signature covers `proofConfigurationHash ∥ proofScopedPublicKey ∥ SHA-256(concatenated mandatory N-Quads)`. Each other disclosed N-Quad is signed over its UTF-8 bytes.
- The label map in a derived `bbs-2023` proof value is an injective Concise Binary Object Representation (CBOR) map with unsigned integer keys `i` and unsigned integer values `n` (#cite("VC-DI-BBS") §§3.2.3–3.2.4).
  Decompression expands each pair to `c14n<i> → b<n>` in shortest decimal notation. Compression reverses this mapping. The expanded keys are exactly the view’s canonical labels.
- BBS ProofVerify (#cite("CFRG-BBS") §3.5.4) receives the derived proof’s presentation header unchanged. Held views undergo the header checks in @sec-disc-queries and `Verify` step 6.
- FD Ed25519 #cite("RFC8032") uses strict verification (#enc("ENC-13")).

== Order <sec-disc-order>

Build checks whole credentials for distinctness under #mreq("VCQ-DAT-5") and uses #rref("DISC-12") for views.
Step 2 of Build calls `Order(request, entry, mode, credentials)` on admitted credentials. Each credential comes with its graph, its issuer record and, for SD, its derived proof.

+ Fail unless `mode` matches the suite’s mode in @tab-compat.
+ Fail on any violation of #rref("DISC-17").
+ For SD, fail if any pair violates #rref("DISC-12").
+ For FD, set `orderKey` to `documentHash`. For SD, use `viewHash` followed by the base-proof identity where defined, or `viewHash` alone for `bbs-2023` (@tab-suites).
+ Return the credential sequence `C` in ascending byte order of `orderKey`.

#rid("DISC-17") P MUST refuse and V MUST reject a credential if any of these conditions holds.

- The issuer record differs from `cfg` in profile, identifier or key type.
- A derived BBS proof lacks the `baseline` proof value header.
- For FD, the issuer record’s `signedMessage` differs from `proofConfigurationHash ∥ documentHash`.

#rid("DISC-12") P MUST refuse and V MUST reject SD pairs possibly sharing a base proof. This condition holds exactly when base-proof identities match (`ecdsa-sd-2023`) or issuer records have equal `issuer` values (`bbs-2023`).

== GraphName and blank node labels <sec-disc-names>

`GraphName(request, entry, i)` returns to Build a blank node labeled `g` followed by the shortest decimal spelling of the zero-based index `i` in `C`.

#rid("DISC-13") At step 3 of Build, P and V MUST replace each canonical blank node label `ℓ` in the graph at index `i` with the string formed by `c`, the shortest decimal spelling of `i`, `_` and `ℓ` in that order.

== Commit <sec-disc-commit>

`Commit(request, entry, policy, mode, C, salt)` returns `k` to Create step 9 and `Verify` step 7.
The parameter `policy` is the authorization set. The sequence `C` includes the ordered issuer records and has length `n`.
`Commit` fails unless `mode` matches the suite’s mode in @tab-compat and the salt contains exactly 32 bytes with at least one nonzero byte.
Here `H` denotes the effective hash. Each `for each` clause concatenates items in `C` order.

#rid("DISC-15") P MUST use the agreed salt for an agreed commitment. Otherwise draw 32 bytes uniformly at random from a source suitable for key generation and retry on all zeros.

*FD*

+ Compute `policyDigest` by applying `H` to the concatenation in #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] #cite("ZKSPARQL-ZKVM").
  Use the policy string for `cfg` (@tab-suites) and the ordered FD key table. Encode issuer and verification method IRIs in UTF-8 and keys as in @tab-suites. For compatibility with existing commitments, omit `frame(signature-mode:revealed)` at step 4.
  Use the zkVM dataset rule, the fourteen fixed capacities in zkVM Table 9 and `EVALUATION`, the #link("../zksparql-zkvm-method/#sec-zkvm-entry")[zkVM limits text] with all Table 8 values at their maxima.
  Capacities 10–12 and `EVALUATION` apply only to this digest.
+ Return the following digest as `k`, retaining the literal domain even for `ecdsa-rdfc-2019`.

  ```
  H("sparq:proved-evaluator:authenticated-rdf:eddsa-rdfc-2022:scoped-union:v5" ∥ 0x00
    ∥ policyDigest ∥ salt ∥ u32le(n)
    ∥ for each credential of C: documentHash ∥ proofConfigurationHash)
  ```

FD commits to ordered canonical documents and canonical proof configurations (#mreq("VCQ-STM-3")), excluding signatures, JSON spelling and accepted profile sets in trust requirements.

For inputs both methods admit, FD and zkVM produce byte-identical `policyDigest` (#link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15]) and `k` (#link("../zksparql-zkvm-method/#req-zkvm-22")[ZKVM-22]) under these six conditions.

- The effective hashes match. zkVM version 5 (`urn:sparq:vcq:method:risc0-authenticated-rdf:v5`) fixes SHA-256 (#link("../zksparql-zkvm-method/#req-zkvm-34")[ZKVM-34]).
- The zkVM entry names the `cfg` suite.
- The zkVM presentation uses hidden mode.
- The zkVM entry omits `limits` or sets every zkVM Table 8 member to its maximum.
- The derived key tables match. It suffices that every trust requirement listing a key of the `cfg` type names `vcq:DataIntegrityRdfc`.
- The salt, ordered canonical documents and canonical proof configurations match.

An agreed commitment remains subject to the request’s signature mode (#mreq("VCQ-REQ-20")).

*SD*

+ Return the following digest as `k` with the literal domain unchanged.

  ```
  H("sparq:selective-disclosure:v1" ∥ 0x00 ∥ salt
    ∥ for each credential of C: viewHash)
  ```

SD commits to ordered canonical view documents (#mreq("VCQ-STM-3")), excluding derived proofs, base-proof identities, JSON spelling and underlying credentials.
Identical visible graphs and salt give identical `k` across source credentials.

Absent collisions in @tab-security’s commitment hashes, `k` fixes ordered committed data, salt and, for FD, all key-table issuers, verification methods and key bytes #cite("ZKSPARQL-SECURITY").

== Prove <sec-disc-prove>

Step 12 of Create calls `Prove(request, entry, statement, witness)`. Release approval is not an input.
The witness contains the salt and disclosed credentials in `C` (the outputs of `Derive` for SD).

+ If either SD exclusion in @sec-disc-queries applies, raise `RESULT_NOT_PROVABLE_ERROR`.
+ Form the frame specified by #rref("DISC-11") with `h`, the credentials in any order and the salt.
+ Serialize the frame as UTF-8 JSON to obtain `proofBytes`.
+ Require `ok` from `Verify(request, entry, statement, proofBytes)`.
+ Return `proofBytes`.

== Verify <sec-disc-verify>

`Verify(request, entry, statement, proofBytes)` takes its keys from the stored request. It takes no verifier environment and reads neither the time nor local trust material.

+ Require `ok` from `Supports(request, entry)` and then from `EstablishKey(request, entry)`.
+ Enforce @tab-limits row 12 on `proofBytes`. Obtain `frameDigest`, `credentials` and `salt` from `Parse(proofBytes)`.
+ Set `policy` to the authorization set from step 3 of Resolve Issuer Policy (#msec("sec-alg-policy")). Require every comparison below.

  #table(columns:(auto,1fr),
    [Value],[Required match],
    [`statement.request`],[`request` by digest],
    [`statement.entry`],[`entry` in `method`, `verificationKey` and `parameters`. Only this comparison equates absent `inProofHash` with explicit SHA-256 (#mreq("VCQ-HASH-2")). The request digest covers the entry as received.],
    [`frameDigest`],[`h`],
    [`statement.policy`],[Same entries as `policy`],
    [`statement.signatureMode`],[`entry.parameters.mode`],
    [`statement.revealedRecords`],[Empty sequence],
    [`statement.resultKind`],[`ResultKind(request, entry, statement.signatureMode)`],
  )
+ Check @tab-limits row 1 and require a nonzero salt byte.
+ Run Build on `request`, `entry`, `policy`, `statement.signatureMode` and each credential’s JSON text with the profile in `cfg`. Obtain `C`, the dataset `D` and the ordered issuer records.
+ Check #rref("DISC-18") for each applicable derived proof.
+ Require `Commit(request, entry, policy, statement.signatureMode, C, salt)` to succeed and equal `statement.inputCommitment` bytewise.
+ Evaluate `request.query` over `D` per @sec-disc-queries with #rref("DISC-19") and #rref("DISC-23"). Require `statement.result` to equal the following `CanonicalResult` bytes.

  #table(columns:(auto,1fr),
    [FD ASK],[Use the canonical encoding of the returned boolean.],
    [FD SELECT],[Use the canonical sequence from #rref("DISC-5").],
    [SD ASK],[Require the boolean `true` and use its canonical encoding.],
  )
+ Return `ok`.

#rid("DISC-18") Where `cfg` requires header binding, P MUST set every derived proof’s presentation header to the 32 bytes of `h`. V MUST reject mismatches.

#rid("DISC-22") `Verify` MUST read from `request` only values determined by the stored request’s canonical N-Quads.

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

Issuer authentication requires correctly listed keys, correct verification, EUF-CMA for issuer and proof-scoped keys, destruction of proof-scoped private keys after signing, knowledge soundness of BBS proofs where applicable and collision resistance for SHA-256 and the selected hash #cite("ZKSPARQL-SECURITY").

DA4 assumes correct software. DA5 assumes the cryptographic claims in @tab-security under their stated conditions. DA6 assumes conforming holder output and independent randomness for the salt and BBS proofs #cite("ZKSPARQL-SECURITY").

== Soundness and completeness <sec-disc-sec-soundness>

Let E be false acceptance (#msec("sec-statement"), Definition 7, #mreq("VCQ-STM-1")) for a stored request and entry with one to four credentials and n accepted issuer keys. For full disclosure and `ecdsa-sd-2023`, Verify reads w, and E#sub[ℛ] has probability zero under DA4 and, for `ecdsa-sd-2023`, DA2. For `bbs-2023`, w is the output of the extractor X#sub[Bb], and Pr[E#sub[ℛ]] ≤ ε#sub[Bb], its knowledge error, under DA4 and DA5. E#sub[gen] has probability at most n·εEUF + εcom under DA5, where εEUF bounds forgery of a credential or view under one key, including collisions of the suite’s hashes, and εcom bounds two openings of one agreed k under the effective hash (@tab-security, #cite("ZKSPARQL-SECURITY")). #mreq("VCQ-STM-1") is unmet for every configuration against quantum adversaries (@tab-security, Q).

Under #mreq("VCQ-STM-2") and DA4, a witness meeting the configuration and limits yields an accepted proof outside the two SD exclusions (@sec-disc-queries, #cite("ZKSPARQL-SECURITY")).

== Statement binding <sec-disc-sec-binding>

Binding a frame directly to one statement assumes DA4 and SHA-256 collision resistance for `h` (#mreq("VCQ-STM-4"), #mreq("VCQ-STM-6"), #cite("ZKSPARQL-SECURITY")).

== Security by configuration, classical and quantum <sec-disc-sec-table>

Each cell in @tab-security gives classical / quantum assurance (#msec("sec-adversaries")). Within either side, a comma requires both codes. Ed, Ec, Sd and Bb also require H.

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

DL, CR and RF denote discrete logarithm hardness, collision resistance and random-oracle premises (#msec("sec-premises")).

#table(columns:(auto,1fr),
  table.header([Code],[Conclusion and dependencies #cite("ZKSPARQL-SECURITY")]),
  [I],[Extension to whole credentials assumes an injective embedding of each view (DA1), distinct credentials under #rref("DISC-12") with one `ecdsa-sd-2023` base proof per issuer and graph (DA2), and admissible whole graphs with matching issuers (DA3).],
  [A],[See @sec-disc-sec-soundness.],
  [R],[Answer agreement assumes DA4 independently of signature hardness and DA2.],
  [B/Bq],[See @sec-disc-sec-binding with H/Hq respectively.],
  [Ed],[Strict Ed25519 unforgeability assumes DLE and MA1 of #cite("ZK-MERKLE-CRYPTOSUITE") (DA5).],
  [Ec, Sd],[P-256 unforgeability assumes DL-P256 and the signing hypotheses for issuer and applicable proof-scoped keys. Sd also assumes the security of the complete `ecdsa-sd-2023` construction (DA5).],
  [Bb],[For the specified BBS suite, signature unforgeability and knowledge soundness of the non-interactive proof with extractor X#sub[Bb] and knowledge error ε#sub[Bb] assume DL-BLS12 and DA5.],
  [Q],[Quantum key recovery defeats each indicated property.],
  [H/Hq, P/Pq],[The binding claims assume CR-SHA256 and CR-P2 respectively at the classical and quantum bounds in #msec("sec-premises").],
  [C/Cq, Cp/Cpq],[Computational hiding from parties without the proof assumes RF-SHA256 or RF-P2 respectively, the concrete Poseidon2 construction where applicable and a secret, independent, high-entropy salt even for agreed commitments (DA5, DA6).],
  [W/Wq],[Hiding beyond the disclosures in @sec-disc-priv-learns assumes HMAC-SHA-256 is pseudorandom. It covers observers with the presentation and public data but neither the base proof nor the label key. Wq allows for quantum search of the label key.],
  [Z],[Non-interactive BBS proofs are assumed to hide undisclosed messages even from unbounded verifiers (DA5).],
  [L],[See @sec-disc-priv-link.],
  [N],[Recipients can reframe disclosures for compatible requests without evidence of post-request possession.],
  [G],[Given Bb, header binding and an unpredictable challenge, each BBS proof generator is assumed to have known a valid signature and its message scalars after request creation. The withheld messages, the serialized base proof and the frame assembler’s identity remain undetermined.],
  [M],[At most one acceptance per challenge depends entirely on the atomic challenge store (STORE in #msec("sec-premises"), #mreq("VCQ-ALG-13")).],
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

With listed keys and either hash, verifiers see the credential count, salt and each verification method IRI.

#table(columns:(auto,1fr),
  [FD],[FD reveals every triple and issuer proof, including the signature and optional `created`.],
  [SD],[SD reveals each view and its derived proof, including the proof options and any `created` value. Mandatory and pointer-selected statements can extend beyond the query matches.],
  [`ecdsa-sd-2023`],[The proof reveals the base signature, proof-scoped public key, signatures on shown non-mandatory N-Quads, blank node labels and mandatory positions.],
  [`bbs-2023`],[The randomized proof exposes labels, shown positions and the presentation header. Proof length and disclosures reveal the signed N-Quad count. Shuffled labels can indicate the blank node count #cite("VC-DI-BBS").],
)

== Linkability <sec-disc-priv-link>

Under DA5, fresh BBS proofs are unlinkable through the issuer signature. Recurring observations make all eight presentation configurations linkable #cite("ZKSPARQL-SECURITY").
The table classifies each observation under #mreq("VCQ-MTH-11").

#table(columns:(auto,1fr),
  [Request-determined],[`requestDigest`, `request_digest` and BBS presentation headers equal `h`. The request fixes `proof.challenge`, `proof.domain`, `@context` (#mreq("VCQ-DOC-2")) and `type`. The `reuseMode` member appears exactly when requested and then equals `freshProof` (#mreq("VCQ-PRE-11")). Verify Answer Presentation steps 3, 4 and 6 and `Verify` steps 3 and 6 enforce these rules. DA6 assumes fixed `proof.type` and `proof.proofPurpose` (#mreq("VCQ-PRE-1")).],
  [Choices],[Each of `proof.proofMethod` and `signatureMode` is request-determined when the request allows one option and recurring otherwise.],
  [Commitment],[For an agreed commitment, `inputCommitment` and `dataset.salt` recur and identify the agreed credentials. Otherwise the salt is fresh (#rref("DISC-15"), DA6) and the commitment remains recurring.],
  [Recurring],[Observations include `dataset.credentials` with proofs, the credential count, frame length, each proof value’s length and verification method IRIs. When several keys are listed, the key each proof verifies under also recurs. An issuer can give one key several IRIs and vary them by issuance (#mreq("VCQ-AUT-6")). The label key fixes disclosed blank node labels per base proof.],
  [BBS derivation],[Only `bbsProof` is fresh in a new derivation (DA6). Options, disclosures, labels, positions and counts recur. A held view binds one request, so a different request requires a fresh derivation.],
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
  [`vectors.rs`],[FD signatures],[Signing inputs cover `proofConfigurationHash ∥ documentHash` for both registered FD suites and local ML-DSA-44.],
  [`answers.rs`],[`Prove`, `Verify`],[Three RDFC suites pass FD and both selective suites pass SD. Changed inputs fail.],
  [`issuance.rs`],[Local FD],[All seven suites match the commitment from `ZkVm::development()` (development replay). Changes to the document or proof fail.],
  [`answers.rs`],[`ecdsa-sd-2023` refusals],[The prover refuses unsupported constructs and queries false on views. Check Result rejects presented `false`.],
  [`answers.rs`],[P-256 FD Verify, Commit],[The published credential passes. Its commitment matches development replay.],
),caption:[Tests in `proof-methods/answers/tests` at `4b18f3d58`]) <tab-vectors>

= Implementation status <sec-disc-status>
This section is non-normative.

The local v1 methods use SHA-256 as their in-proof hash. #cite("ZKSPARQL-IMPL") compares the adapter with v3.

#figure(table(columns:(1fr,1fr),
  [Part],[Implementation],
  [Request, presentation, entry],[The request digest covers the five required #rref("DISC-9") fields plus `resultKind` and binds each issuer key to its suite. Verification checks the presented kind against the declaration.],
  [Disclosed credentials],[RDF records carry N-Quads and proof bytes. For ES256 the adapter preserves the encoded header and payload of the JSON Web Signature (JWS), verifies their original bytes and expands the JSON-LD payload. General JSON-LD input remains pending.],
  [Disclosure frame],[The prototype uses a local frame. Conformance to #rref("DISC-11") is unverified.],
  [Service steps],[`answers.rs` exercises method `Verify`. The prototype’s use of Verify Answer Presentation, including Resolve Issuer Policy and challenge consumption by Accept, remains unverified (#msec("sec-alg-verify"), steps 9, 13 and 15).],
  [Configurations],[For `ecdsa-sd-2023` and baseline `bbs-2023`, local FD derives proofs over all available statements.],
  [Result kind],[Six FD paths, including baseline BBS, give exact answers. FD with `ecdsa-sd-2023` and both SD paths use `positiveDisclosed`. Evidence for these paths covers contained positive ASK answered `true`.],
  [Graph names and labels],[The adapter uses Poseidon2 for graph names and numbers credentials from 1 in blank node labels.],
  [Result comparison],[Canonical comparison is pending.],
),caption:[`proof-methods/answers` at `4b18f3d58`]) <tab-implementation>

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

DISC-6, DISC-7 and DISC-14 remain reserved after retirement. DISC-16 remains reserved after its rule moved to #msec("sec-profile-sd").

= Revision history <sec-disc-revisions>
This section is non-normative.

The first standalone draft appeared on 14 December 2026. On 16 December 2026 `v2` replaced `urn:sparq:vcq:method:full-disclosure:v1` and `urn:sparq:vcq:method:selective-disclosure:v1` because verifier checks changed (#mreq("VCQ-MTH-1"), @tab-limits rows 12–13, #rref("DISC-21")–#rref("DISC-23")). On 24 December 2026 `v3` replaced `v2` because the `disclosed` signature mode was retired. The `v1` and `v2` IRIs are reserved.

The 16 December revision also changed reference counts (#rref("DISC-10")), datatype handling (#mreq("VCQ-ANS-7")), SD exclusions (@sec-disc-queries), Ed25519 verification (#enc("ENC-13")), context copies (@tab-declaration row 8a), vectors (@sec-disc-vectors), columnar compatibility (@tab-compat e), assumptions DA1–DA6 (@sec-disc-security), observation classes (@sec-disc-priv-link) and assurances (@tab-security).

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
  ("ZK-TERM-ENCODINGS", [The sparq project. #link("../zk-term-encodings/")[#emph[RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs]].
    Unofficial Proposal Draft, 24 December 2026. Published as `zk-term-encodings`.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #link("../zksparql-answers/")[#emph[SPARQL Query Answers over Verifiable Credentials]].
    Unofficial Proposal Draft, 24 December 2026. Published as `zksparql-answers`.]),
  ("ZKSPARQL-ZKVM", [The sparq project. #link("../zksparql-zkvm-method/")[#emph[zkVM Proof Method for SPARQL Query Answers]].
    Unofficial Proposal Draft, 24 December 2026. Published as `zksparql-zkvm-method`.]),
))

== Informative references <sec-disc-refs-informative>
This section is non-normative.

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #link("../zksparql-security/")[#emph[Security Analysis of the ZK-SPARQL Specifications]].
    Informative, 24 December 2026 snapshot. Published as `zksparql-security`.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: A Faster
    Version of the Poseidon Hash Function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #link("../zk-columnar-credentials/")[#emph[Columnar Credentials for Zero-Knowledge Proofs over RDF]].
    Unofficial Proposal Draft, 24 December 2026. Published as `zk-columnar-credentials`.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #link("../zk-merkle-cryptosuite/")[#emph[Merkle-Root Cryptosuites for RDF Verifiable Credentials]].
    Unofficial Proposal Draft, 24 December 2026. Published as `zk-merkle-cryptosuite`.]),
  ("ZKSPARQL-IMPL", [The sparq project. #link("../zksparql-implementation-report/")[#emph[Implementation Report for SPARQL Query Answers over Verifiable Credentials]].
    Non-normative report, 24 December 2026. Published as `zksparql-implementation-report`.]),

))
