// SPARQL query answers over verifiable credentials: the query request a verifier service
// sends, the answer presentation a holder service returns, the issuance profiles that turn a
// secured credential into an RDF graph, the statement an answer presentation asserts, and the
// verifier's procedure. Proof methods are specified in their own documents.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "SPARQL Query Answers over Verifiable Credentials")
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

#let prem(id) = context {
  if target() == "html" {
    html.elem("span", attrs: (class: "prem-id", id: "prem-" + lower(id)))[#id]
  } else { strong(id) }
}

#let enc(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let esec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-term-encodings/#" + name))[#raw(name)]
  } else [#cite("ZK-TERM-ENCODINGS") #raw("<" + name + ">")]
}
#let sig(id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#req-" + lower(id)))[#id]
  } else { text(id) }
}
#let ssec(name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../zk-signature-algorithms/#" + name))[#raw(name)]
  } else [#cite("ZK-SIGNATURE-ALGORITHMS") #raw("<" + name + ">")]
}

// Property tables generated from the SHACL shapes of @sec-shapes. The JSON is written by
// site/scripts/gen-vcq-shape-tables.py from site/public/ns/vcq/shapes.ttl; do not edit it.
#let vcq-shapes = json("_generated/vcq-shapes.json").shapes
#let vcq-shape(name) = vcq-shapes.find(s => s.shape == name)
#let shape-words = (
  "xsd:string": ("string", "strings"),
  "xsd:nonNegativeInteger": ("non-negative integer", "non-negative integers"),
  "xsd:dateTime": ("time", "times"),
  "xsd:boolean": ("boolean", "booleans"),
  "sec:multibase": ("byte string", "byte strings"),
  "sec:cryptosuiteString": ("cryptosuite name", "cryptosuite names"),
  "rdf:JSON": ("JSON value", "JSON values"),
  "sh:IRI": ("IRI", "IRIs"),
  "sh:BlankNode": ("object", "objects"),
  "sh:BlankNodeOrIRI": ("object", "objects"),
)
#let shape-label(l) = if l.contains(" ") { lower(l.first()) + l.slice(1) } else { l }
#let shape-value(p) = {
  let per = if p.maxCountPerObject != none { p.maxCountPerObject } else { p.maxCount }
  let many = per == none or per > 1
  let vals = p.at("in")
  if p.hasValue != none {
    raw(p.hasValue)
  } else if vals != none {
    let ts(last) = vals.map(raw).join(", ", last: last)
    if vals.len() == 1 { raw(vals.first()) }
    else if many and p.minCount == vals.len() [list of #ts(" and ")]
    else if many [list of one or more of #ts(" and ")]
    else [one of #ts(" or ")]
  } else {
    let key = if p.datatype != none { p.datatype } else if p.nodeKind != none { p.nodeKind } else { "sh:BlankNode" }
    let w = shape-words.at(key, default: (key, key))
    if many [list of #w.at(1)] else [#w.at(0)]
    if p.node != none [ (#shape-label(vcq-shape(p.node).label))]
  }
}
#let shape-desc(p) = {
  let d = if p.description != none { p.description } else if p.comment != none { p.comment } else { "" }
  let stop = p.seeAlso != none and d.ends-with(".")
  if stop { d = d.slice(0, -1) }
  for (i, part) in d.split("`").enumerate() {
    if calc.odd(i) { raw(part) } else {
      let pos = 0
      for m in part.matches(regex("VCQ-[A-Z]+-[0-9]+")) {
        part.slice(pos, m.start)
        rref(m.text)
        pos = m.end
      }
      part.slice(pos)
    }
  }
  if p.seeAlso != none [ (#ref(label(p.seeAlso)))]
  if stop [.]
}
#let shape-table(..names) = {
  let names = names.pos()
  set text(size: 9pt)
  table(
    columns: (auto, 1.2fr, auto, 2fr),
    table.header[JSON-LD term][Value][Level][Description],
    ..for name in names {
      let s = vcq-shape(name)
      let rows = ()
      if names.len() > 1 {
        rows.push(table.cell(colspan: 4)[#strong(s.label) (#raw(name))])
      }
      for p in s.properties {
        let level = if p.minCount != none and p.minCount >= 1 [REQUIRED] else if p.requiredWhen != none [REQUIRED when #rref(p.requiredWhen) applies] else [OPTIONAL]
        rows += (raw(p.member), shape-value(p), level, shape-desc(p))
      }
      rows
    },
  )
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This section is non-normative.

  A holder’s presentation answers a verifier’s SPARQL query over verifiable credentials and proves the answer and credentials meet the verifier’s conditions.
]

#sotd()

This section is non-normative.

This proposal has no W3C standing. The sparq prototypes lack external audits. #cite("SPARQL12-QUERY"), #cite("RDF12-CONCEPTS"), #cite("VC-CONFIDENCE-METHOD") and #cite("VC-DI-BBS") remain W3C drafts. #cite("ZK-TERM-ENCODINGS") defines term encoding and the Poseidon2 profile. #cite("ZK-SIGNATURE-ALGORITHMS") defines the two Poseidon2 signature algorithms.

= Introduction <sec-intro>

== Overview <sec-overview>

This section is non-normative.

*Example 1* (@sec-ex-over18). A venue asks whether a driver is at least 18. The experimental #cite("VDL-VOCAB") v1 context types `birthDate` as `xsd:dateTime`. The Road Transport Department of Cyprus encodes 1998-08-28 as `1998-08-28T00:00:00Z`.

The venue lists the department’s key, so the query needs no licence-specific type test. Prefixes follow @sec-terminology with `vdl:` for `https://w3id.org/vdl#`.

```sparql
ASK {
  GRAPH ?credential {
    ?root a cred:VerifiableCredential .
    ?root cred:credentialSubject ?driver .
    ?driver vdl:license ?licence .
    ?licence vdl:birthDate ?born .
  }
  FILTER (?born <= "2008-12-13T00:00:00Z"^^xsd:dateTime)
}
```

A #dfn[zero-knowledge proof] reveals only declared information including the result. An #dfn[attestation] is a hardware-protected environment’s signed report of its evaluation. #dfn[Disclosure] gives the verifier credentials or selected claims with proofs for evaluation.

== Terminology <sec-terminology>

#table(columns: (2fr,3fr),
  table.header[Source][Imported terms],
  [#cite("VC-DATA-MODEL-2.0")],[Verifiable credential (credential), verifiable presentation, issuer, holder, verifier, claim, credential subject, validity period, securing mechanism],
  [#cite("VC-DATA-INTEGRITY") (DI)],[Cryptosuite, verification method, proof purpose],
  [#cite("CID")],[Controlled identifier document, Multikey, assertion method, multibase],
  [#cite("RDF12-CONCEPTS") \ #cite("RDF12-SEMANTICS")],[Dataset, default graph, named graph, graph name, IRI, literal, blank node, triple, triple term, RDF merge],
  [#cite("SPARQL12-QUERY")],[Query form, graph pattern, solution mapping (solution), solution sequence],
  [#cite("RDF-CANON")],[Canonical N-Quads],
)

#table(columns: (1fr,2.5fr),
  table.header[Term][Meaning],
  [#dfn[Quad]],[A triple paired with its graph],
  [#dfn[Query request] (QR)],[A resource of type `vcq:QueryRequest` carrying the SPARQL query text Q and conditions on the answer],
  [#dfn[Answer presentation] (AP)],[A verifiable presentation of type `vcq:QueryAnswerPresentation` carrying Q’s result R (a solution sequence, a boolean or an RDF graph) and secured by the presentation proof],
  [#dfn[Presentation proof]],[The `vcq:QueryAnswerProof` node naming the proof method and carrying its proof (@sec-presentation-proof)],

  [#dfn[Issuer proof]],[Evidence that the issuer secured all or part of a credential],
  [#dfn[Issuer signature]],[A signature under the issuer’s key that the issuer proof carries or proves known],
  [#dfn[Signed message]],[The input bytes to the signature algorithm],
  [#dfn[Issuance profile]],[A procedure that checks a mechanism’s issuer proof and returns a #dfn[credential graph] (claims and metadata) and an #dfn[issuer record] (proof values)],
  [#dfn[Secured view]],[A document carrying a #dfn[view] (a subgraph the issuer authenticated independently) and its issuer proof],

  [#dfn[Issuer policy]],[Acceptable keys specified through #dfn[trust requirements] pairing key sources with profiles],
  [#dfn[Resolved policy]],[`open` or an #dfn[authorization set] of tuples (issuer IRI, verification method IRI, public key, profiles)],
  [#dfn[Issuer decision]],[The verifier’s ruling under open issuers (Table 2)],
  [#dfn[Signature mode]],[How V establishes issuer signature validity (Table 5)],
  [#dfn[Credential checks]],[Holder binding, status, validity and freshness (@sec-credential-checks)],

  [#dfn[Input dataset] D],[The RDF dataset built from a sequence C = (c₀,…,cₙ₋₁) of secured credentials or secured views, n ≥ 0],
  [#dfn[Result kind]],[An exact answer over whole graphs, a contained result over views that also answers Q over whole graphs, or authenticated matches over views (@sec-answers)],
  [#dfn[Statement] x],[The public record in @sec-statement],
  [#dfn[Witness] w],[The holder’s values related to x],
  [#dfn[Proof method]],[A procedure identified by an IRI for producing and verifying evidence that x has a witness],
  [#dfn[Method proof]],[The bytes of that evidence for x],
)

The #dfn[verifier service] V creates requests, retains their bytes (the #dfn[stored request]) and verifies presentations. The #dfn[holder service] H answers requests. H’s #dfn[prover] runs Prove and V’s #dfn[verifier component] runs method Verify (@sec-operations). @sec-alg-digest defines the request digest h. Failure means refusal by H or a method or rejection by V, ending processing with an error (@sec-errors). V accepts when @sec-alg-verify returns `verified` true.

Numbers after algorithm names denote steps (@sec-algorithms).

A #dfn[configuration] names method components. The #dfn[dataset commitment] k is the method’s digest of an ordered projection of C (the committed data), optionally with a random #dfn[salt] s. The method specifies whether V receives s. H and V fix an #dfn[agreed dataset commitment] outside the protocol before QR carries it as `inputCommitment`.

#table(columns: (auto,1fr),
  table.header[Prefix][Namespace IRI],
  [`vcq:`],[`https://w3id.org/sparq/vcq#`],
  [`vcqsh:`],[`https://w3id.org/sparq/vcq/shapes#`],
  [`sh:`],[`http://www.w3.org/ns/shacl#`],
  [`cred:`],[`https://www.w3.org/2018/credentials#`],
  [`sec:`],[`https://w3id.org/security#`],
  [`status:`],[`https://www.w3.org/ns/credentials/status#`],
  [`xsd:`],[`http://www.w3.org/2001/XMLSchema#`],
  [`rdf:`],[`http://www.w3.org/1999/02/22-rdf-syntax-ns#`],
)

== Conformance <sec-conformance>

All text is normative except the abstract, status, marked sections, examples and notes. BCP 14 (#cite("RFC2119"), #cite("RFC8174")) applies only to uppercase MAY, MUST, MUST NOT, OPTIONAL, REQUIRED, SHOULD and SHOULD NOT. A bracketed `VCQ-<group>-<n>` identifier governs every sentence, step and table until the next identifier or heading. Products conform by meeting all Table 13 requirements for their class.

#table(columns: (auto,1fr),
  table.header[Class][Product],
  [QR, AP],[Query request and answer presentation JSON-LD documents respectively],
  [V, H],[Verifier and holder software respectively],
  [M],[Proof method specification (@sec-method-conformance governs implementations)],
  [IP],[External issuance profile specification],
  [VO],[Served vocabulary and context, all versions],
)

Only the securing mechanism’s specification governs issuers. New methods and profiles use new IRIs. New policy forms and checks use new terms with a new context URL.

#rid("VCQ-CNF-1") Each service MUST implement a usable combination of method, profile, policy form and signature mode. Conformance claims MUST list implemented combinations, their checks and query forms, and whether the service supports agreed commitments.

#rid("VCQ-CNF-2") If no implemented combination applies, H MUST refuse the request and V MUST reject the presentation.

#rid("VCQ-CNF-3") The context URL identifies the QR and AP version. VO MUST preserve meanings per URL. Changed meanings MUST use new terms or a new context URL.

= Data Model <sec-data-model>

== Serialization and common rules <sec-common>

In compacted JSON-LD 1.1 (#cite("JSON-LD11")), QR encodes an RDF graph (`application/ld+json`) and AP a dataset (`application/vp`).

#rid("VCQ-DOC-1") Documents MUST use UTF-8 JSON (#cite("RFC8259")), unique names per object, Unicode scalars in decoded names and strings, and integers of magnitude ≤2⁵³−1 for numbers. Receivers MUST fail immediately on violations.

#rid("VCQ-DOC-2") Documents MUST contain `@context` in the top-level object alone. QR MUST use `"https://w3id.org/sparq/vcq/v1"`. AP MUST use `["https://www.w3.org/ns/credentials/v2","https://w3id.org/sparq/vcq/v1"]`.

#rid("VCQ-DOC-3") Services MUST use local copies with the #rref("VCQ-VOC-1") digests and MUST NOT retrieve contexts over the network.

#rid("VCQ-DOC-4") The #dfn[exempt values] E are the values of `result`, `parameters` and `resultGraph` (whose properties and types are absolute IRIs). Elsewhere, names MUST be `@context` or terms from either context. Receivers MUST fail otherwise.

#rid("VCQ-DOC-5") Documents MUST convert #dfn[losslessly], preserving all data through expansion and deserialization (#cite("JSON-LD11-API"), DI). Receivers MUST fail on any loss. Outside values typed `@json`, check each name before expansion can drop it. Names are keywords or expand to keywords or absolute IRIs. Types are `@json` or expand to absolute IRIs. Other IRIs are absolute after expansion. Null members and base directions constitute loss. Language tags are well formed under #cite("BCP47").

#rid("VCQ-DOC-6") Arrays outside E MUST be nonempty.

#rid("VCQ-DOC-7") Receivers MUST fail on violations of #rref("VCQ-DOC-6").

#rid("VCQ-DOC-8") Byte strings in properties defined here MUST use multibase `u` (unpadded base64url with zero unused bits). Their RDF datatype is `sec:multibase`. `publicKeyMultibase` retains Multikey encoding except in #rref("VCQ-REQ-10").

#rid("VCQ-DOC-9") Digests defined here MUST use SHA-256 (#cite("FIPS180-4")), yielding 32 bytes before encoding.

#rid("VCQ-DOC-10") Times MUST use the `xsd:dateTimeStamp` lexical form with a zone. Times are compared as instants.

#rid("VCQ-DOC-11") Outside SPARQL operators, services and methods MUST compare strings and IRIs by unnormalized Unicode code points and language tags after ASCII lowercasing.

#rid("VCQ-DOC-12") The `@json` values of `parameters` and `result` MUST yield `rdf:JSON` literals in the lexical form defined by the JSON Canonicalization Scheme (JCS, #cite("RFC8785")). Literals in the result graph retain their lexical form.

#rid("VCQ-DOC-13") Outside E, each property MUST occur once under its term with the representation below (@sec-shapes). Objects MUST contain only shape members and any top-level `@context`. Each MUST include its own REQUIRED members even for repeated issuer keys. Receivers MUST fail on extras, including context-defined names. Algorithms read objects as term-to-value maps. Lists MUST use arrays even for singletons. Order has no significance. Elements MUST be distinct except in `holderBinding.issuer`.

#table(columns: (1fr,1fr),
  table.header[Value outside E][JSON representation],
  [Integer, boolean, object],[Number, boolean, object respectively],
  [JSON value],[Any JSON],
  [Term, choice of terms or Table 4 `securingMechanism` value],[The term itself],
  [`id` and other IRI values],[Absolute IRI strings unchanged by expansion, except for Table 4 `securingMechanism` terms and the Multikey object in #rref("VCQ-PRE-6")],
  [Other values],[Strings],
)

== Query request <sec-request>

#rid("VCQ-REQ-1") QR MUST satisfy `vcqsh:QueryRequestShape` (Table 1) and `vcqsh:IssuerPolicyShape`.

*Table 1. Request properties*

#shape-table("vcqsh:QueryRequestShape")

#rid("VCQ-REQ-2") V MUST retain each sent QR’s bytes through `validUntil`.

=== Query <sec-query>

#rid("VCQ-REQ-3") `query` MUST carry Q as SPARQL text.

#rid("VCQ-REQ-4") Q MUST be a SPARQL 1.2 SELECT, ASK or CONSTRUCT query evaluated under SPARQL 1.2 semantics with simple entailment. Any `VERSION` MUST be `"1.2"`.

#rid("VCQ-REQ-5") Q’s IRIs MUST be absolute or resolved solely by its `BASE`. An unresolved relative string in `IRI` or `URI` causes an expression error.

#rid("VCQ-REQ-6") Q MUST read D alone. Q MUST NOT contain `FROM`, `FROM NAMED`, `SERVICE`, `NOW`, `RAND`, `UUID`, `STRUUID` or zero-argument `BNODE`.

#rid("VCQ-REQ-25") Outermost `SELECT DISTINCT` or `REDUCED` with `ORDER BY` MUST order only by `head.vars` variables (@sec-canonical-result), including aliases and `SELECT *` variables, bare or within `ASC` or `DESC`.

=== Issuer policy <sec-trust>

#rid("VCQ-REQ-7") All `trustedIssuers` requirements MUST share one Table 2 type (the policy form).

*Table 2. Issuer key sources*

#table(columns: (auto,1fr),
  table.header[Form][Key source],
  [Trust-list reference (`TrustListReference`)],[A URL and digest identify the list supplied with AP],
  [Open issuers (`OpenIssuers`)],[H supplies keys for V’s issuer decision],
  [Listed keys (`IssuerKeys`)],[V lists keys in QR],
)

#rid("VCQ-REQ-8") A trust-list reference MUST have one requirement with an HTTP or HTTPS `trustListUrl` and `trustListDigest` matching SHA-256 of the exact list bytes.

#rid("VCQ-REQ-9") With open issuers, QR MUST have one requirement and `signatureMode` equal to `["revealed"]`.

#rid("VCQ-REQ-10") Each issuer key MUST be a Multikey or, if an accepted method declares that type (#rref("VCQ-MTH-5")), a `NativeIssuerKey` (#link("../zk-columnar-credentials/#req-col-44")[COL-44]) or `RegistryIssuerKey` (#link("../zksparql-exact-pq-method/#req-pqx-12")[PQX-12]). Those two encode raw key bytes in multibase `u`. Supports MUST fail for undeclared types. Each key `id` MUST identify one type, `publicKeyMultibase` and issuer throughout QR. Listing authorizes that issuer’s key for assertions.

#note[A verifier that knows an issuer by its identifier retrieves the issuer’s controlled identifier document before it sends QR and lists the assertion methods that it accepts. QR then fixes one key set for both services and for the proof, even if the document changes later.]

=== Securing mechanisms, cryptosuites and signature modes <sec-accepted-securing>

#rid("VCQ-REQ-11") Each `securingMechanism` value in a trust requirement MUST identify an issuance profile by a Table 4 term (#rref("VCQ-DOC-13")) or an external profile’s absolute IRI. Compare expanded IRIs, including the issuer record’s `profile`.

#rid("VCQ-REQ-12") QR MUST include `cryptosuite` if a trust requirement names a profile using suite names. Values MUST be cryptosuite names in the DI `cryptosuiteString` lexical space.

#rid("VCQ-REQ-13") `signatureMode` MUST list one or both Table 5 modes as specified in Table 1.

=== Credential reuse modes <sec-reuse>

The #dfn[credential reuse mode] determines how to prove checks. With `vcq:freshProof`, repeat every check the signature mode assigns for each AP without substituting cached proofs. `vcq:linkedReuse` and `vcq:unlinkedReuse` are reserved pending specifications of checks, linkability and vocabulary.

#rid("VCQ-REQ-24") `reuseMode` MUST include `freshProof` when present. If QR omits `reuseMode`, only `freshProof` is permitted.

#rid("VCQ-PRE-11") AP MUST include `reuseMode` exactly when QR does. When present, its value MUST be a mode QR lists, currently `freshProof`. H MUST NOT select another mode.

=== Proof method entries <sec-entries>

A #dfn[proof method entry] fixes the method, parameters and public #dfn[verification key]. A #dfn[proof system] produces proofs and checks them against that key. Zero-knowledge keys derive from the program that checks credentials and evaluates Q and from any setup data. An #dfn[arithmetic circuit] represents checks as field additions and multiplications. Attestation keys include the measurement (hardware-reported program digest). Direct evaluation of disclosed credentials uses an empty key.

#rid("VCQ-REQ-14") Each method IRI MUST occur at most once per QR. M defines `verificationKey` and `parameters`. #dfn[Request limits] are the method’s exact limits for QR. `parameters` MUST be a JSON object naming accepted configurations and supplying limits the version leaves open. It is `{}` when the version fixes both.

#rid("VCQ-REQ-15") V MUST run Validate (@sec-alg-validate) successfully before sending QR bytes. V MUST list an entry only if Admit (@sec-alg-admit) succeeds for it and V’s verifier component supports every combination the method permits for that entry and QR. Combinations cover configuration, query form, policy form, requested checks, listed mode and accepted profile. V MUST NOT list an entry if its method declares #rref("VCQ-STM-1"), #rref("VCQ-STM-2") or #rref("VCQ-STM-4") unmet, or makes no claim under it, for a combination that the entry permits within V’s limits and an adversary class (@sec-adversaries) in V’s policy. V’s policy MAY exempt a method by name. @sec-method-specs and the `unmet` members of `methods.json` (@sec-vocab-defs) collect these declarations.

=== Bounds <sec-bounds>

#rid("VCQ-REQ-16") QR MUST meet both Table 1 bounds. `maxPresentationBytes` limits AP bytes. `maxResultSize` counts SELECT solutions, CONSTRUCT triples or one ASK result.

=== Challenge, domain and validity window <sec-replay-props>

#rid("VCQ-REQ-17") V MUST generate `challenge` from at least 16 unpredictable random bytes exclusive to QR using #rref("VCQ-DOC-8").

#rid("VCQ-REQ-18") V MUST identify itself by a nonempty `domain` string.

#rid("VCQ-REQ-19") `validFrom` MUST precede `validUntil`. The validity window spans this interval inclusively.

=== Agreed dataset commitment <sec-agreed>

#rid("VCQ-REQ-20") With `inputCommitment`, QR MUST list only entries proving exact answers under the agreed commitment definition. The committed data MUST determine C’s ordered graphs and issuer IRIs up to blank-node renaming. QR values read by Commit (@sec-operations) MUST match the originals. If k depends on mode, QR MUST allow only modes yielding the agreed k. H MUST use the agreed credentials and salt.

=== Credential checks <sec-check-props>

#rid("VCQ-REQ-21") `holderBinding` MUST satisfy `vcqsh:HolderBindingShape`. Binding covers all issuers unless its `issuer` list restricts coverage to those listed, ignoring order and repetition.

#rid("VCQ-REQ-22") A #dfn[status snapshot] fixes a status list credential’s URL, purposes and uncompressed bitstring at one instant (#cite("VC-BITSTRING-STATUS-LIST")). With `statusPolicy`, each `acceptedSnapshot` value MUST be a method-defined snapshot digest and all listed methods MUST share its definition. `allowMissingStatus` defaults to false.

#rid("VCQ-REQ-23") `validityTime` and `earliestCreated` MUST satisfy Table 1 and #rref("VCQ-DOC-10").

== Answer presentation <sec-presentation>

#rid("VCQ-PRE-1") AP MUST satisfy `vcqsh:QueryAnswerPresentationShape` and MUST include each OPTIONAL Table 3 member exactly when its condition holds.

*Table 3. Presentation properties and responsible checks*

#shape-table("vcqsh:QueryAnswerPresentationShape")

=== Result <sec-result>

#rid("VCQ-PRE-2") For SELECT and ASK, AP MUST carry a canonical #cite("SPARQL12-RESULTS-JSON") document as `rdf:JSON` in `result` (@sec-canonical-result).

#rid("VCQ-PRE-3") For CONSTRUCT, AP MUST carry one graph in `resultGraph`, an object containing only `@graph`, a nonempty array of JSON-LD node objects. `resultGraph` MUST omit `@index` and convert losslessly. Each property and `@graph` element MUST yield a triple.

#rid("VCQ-PRE-4") Services MUST scope result blank nodes to that result.

=== Revealed signature records <sec-revealed-records>

#rid("VCQ-PRE-5") A #dfn[revealed signature record] projects the signature, signed message and checking identifiers from an issuer record (@sec-issuance-model). In revealed mode AP MUST carry n records unless method Verify checks the signatures directly under #rref("VCQ-MOD-2"). Records MUST conform to `vcqsh:RevealedSignatureRecordShape` with the values in @sec-shapes. If the Multikey of a verification method holds only a digest of its key, the record MUST carry the raw key in `publicKey`, and V MUST check it against that digest (#cite("ZK-MERKLE-CRYPTOSUITE") MRK-65) and verify with it. Other records MUST omit `publicKey`. The `signedMessage` values MUST differ pairwise. Each `credentialIndex` from 0 through n−1 MUST occur once, with i describing cᵢ.

#rid("VCQ-PRE-6") Under open issuers, records MUST include `issuer` and a Multikey `verificationMethod`. Its `id` MUST match the issuer record’s `verificationMethod`, `publicKeyMultibase` MUST encode its `publicKey` and `controller` MUST match H’s declaration. Equal `verificationMethod.id` values MUST imply equal keys and issuers.

#rid("VCQ-PRE-7") `signatureValue` MUST contain only the issuer signature. When using records H MUST keep issuer proof values beyond #rref("VCQ-PRE-5") and #rref("VCQ-PRE-6") private, including tree salt.

=== Presentation proof <sec-presentation-proof>

#rid("VCQ-PRE-8") `proof` is an embedded securing mechanism (#cite("VC-DATA-MODEL-2.0")) and MUST satisfy `vcqsh:QueryAnswerProofShape` with the values in @sec-shapes.

#rid("VCQ-PRE-9") V MUST select @sec-alg-verify for a presentation with a proof of type `QueryAnswerProof`.

=== Presentation graph <sec-presentation-graph>

#rid("VCQ-PRE-10") AP MUST contain exactly these quads. V MUST reject extras. Graph names are blank nodes. Other blank nodes each occur in one graph. Outside the result graph, triples correspond exactly to #rref("VCQ-DOC-13") members.

#table(columns: (auto,1fr,2fr),
  table.header[Graph][Link from root][Contents],
  [Default],[—],[One blank node as root with both types and Table 3 properties, one blank node per record and, under open issuers, each Multikey node identified by its `id`],
  [Named],[`sec:proof`],[One blank node for the proof],
  [Named],[`vcq:resultGraph` (CONSTRUCT only)],[The result graph],
)

= Issuance Profiles <sec-issuance>

== Model <sec-issuance-model>

An issuer record contains the `issuer`, `verificationMethod` and `profile` IRIs, the verifying `publicKey`, the suite or algorithm `identifier`, `signedMessage` and `signatureValue` where defined, any proof instants `created` and `expires`, and `coverage` (`whole` for the entire authenticated graph or `view` for a subgraph).

#rid("VCQ-ISS-1") For admission or evaluation, services and methods MUST run Obtain Credential Graph (Obtain) or its equivalent to obtain the graph and issuer record. Inputs are a profile IRI, `securedCredential` bytes, any media type used and `keyFor`, mapping verification method IRIs to public keys. Equivalence requires identical failures and records and equal graphs up to blank-node renaming for all inputs with identical contexts and limits. For derived views, Derive (@sec-operations) processes the issuer’s #dfn[base proof] before Obtain reads the view.

Obtain and profiles MUST use the #dfn[context loader] throughout, including node objects, scoped contexts and `@import`. It returns only fixed local copies matching the method’s SHA-256 digest per URL (#rref("VCQ-DOC-3") for protocol contexts). #rref("VCQ-ALG-3") limits apply. Any Obtain failure raises `CREDENTIAL_NOT_ADMITTED_ERROR`.

*Obtain Credential Graph*

+ If `securedCredential` is JSON, parse it per #rref("VCQ-DOC-1").
+ Run the profile (@sec-profile-algorithms) with `keyFor` and the loader. Collect an authenticated map `payload` or RDF dataset `quads` and every issuer record field except `issuer` and `profile`.
+ Run Convert Payload (@sec-conversion) with the record’s coverage. Start at step 1 for a payload or step 4 for quads. Require the graph to equal any returned `signedQuads` up to blank-node renaming.
+ Set `issuerRecord.issuer` to the converted issuer IRI and `issuerRecord.profile` to the input profile IRI. Return `credentialGraph` and `issuerRecord`.

== From payload to credential graph <sec-conversion>

*Convert Payload* (Convert) takes the authenticated data and coverage from Obtain.

+ Require the payload’s `@context` to be an array of strings beginning with `https://www.w3.org/ns/credentials/v2`.
+ Run #cite("JSON-LD11-API") `toRdf` with the loader, a null base, `produceGeneralizedRdf` false and `rdfDirection` unset. Use JCS lexical forms for `rdf:JSON` from expanded type `@json` and preserve other lexical forms.
+ Require lossless conversion (#rref("VCQ-DOC-5")) to an RDF 1.2 dataset `quads`. `rdf:langString` requires a nonempty tag without direction. `rdf:dirLangString` requires both a nonempty tag and a base direction.
+ Require empty named graphs and a default graph free of `vcq:verifiedIssuer` predicates, triple terms and, unless the profile admits them, base directions. Lowercase language tags.
+ Require exactly one node typed `cred:VerifiableCredential` (credential root), with exactly one `cred:issuer` (an IRI) and, for whole coverage, at least one `cred:credentialSubject`.
+ Return the default graph as `credentialGraph` and the issuer IRI as `issuer`.

== Profile registry <sec-profile-registry>

*Table 4. Issuance profile registry* (local names are terms)

#{
  set text(size: 8pt)
  table(columns: (auto,1.5fr,auto,1fr,auto,0.8fr),
    table.header[Profile][Mechanism and identifiers][Signs][Record message][Coverage][Modes],
    [`vcq:DataIntegrityRdfc`],[`eddsa-rdfc-2022` or `ecdsa-rdfc-2019`],[RDF],[Canonical proof configuration hash followed by canonical document hash],[`whole`],[hidden, revealed],
    [`vcq:DataIntegrityJcs`],[`eddsa-jcs-2022`],[JSON],[Same with JCS],[`whole`],[hidden, revealed],
    [`vcq:DataIntegritySd`],[Derived `ecdsa-sd-2023`],[RDF],[Undefined],[`view`],[hidden, revealed],
    [`vcq:DataIntegritySd`],[Derived `bbs-2023`],[RDF],[Undefined],[`view`],[hidden],
    [`vcq:JoseCose`],[`application/vc+jwt` or `application/vc+cose`, JOSE algorithm name],[JSON],[Undefined],[`whole`],[hidden, revealed],
    [`vcq:MerkleRoot`],[Merkle-root suites],[RDF],[Suite message],[`whole`],[hidden, revealed],
    [`vcq:Columns`],[`schnorr-poseidon2-columns-v3`],[RDF],[Suite message],[`whole`],[hidden, revealed],
    [`vcq:Columns`],[`mldsa44-registry-columns-v1`],[RDF],[Suite message],[`whole`],[hidden],
    [`vcq:Columns`],[`ed25519-columns-link-v3` or `mldsa44-columns-link-v3` (provisional)],[RDF],[Undefined],[`whole`],[revealed],
  )
}

For profiles with an undefined record message, revealed mode requires direct signature checks by method Verify (#rref("VCQ-MOD-2")). Such profiles cannot be used with open issuers, which require records.

#rid("VCQ-ISS-2") `vcq:JoseCose` covers JSON Object Signing and Encryption (JOSE) and CBOR Object Signing and Encryption (COSE) envelopes (@sec-profile-jose). The other Table 4 profiles use DI proofs or, for `mldsa44-registry-columns-v1` registry credentials and for the two `link` suites native credentials, identified by cryptosuite names. IP MUST assign an IRI, supply all Table 4 columns and define steps per @sec-profile-algorithms returning a payload or quads satisfying Convert 4–6.

== Reserved profiles <sec-profile-sdjwtvc>

#rid("VCQ-ISS-3") QR MUST NOT name `vcq:VcSdJwt` or `vcq:SdJwtVc`. H MUST refuse and V MUST reject such requests.

== What a profile establishes <sec-profile-establishes>

Under suite and context assumptions the signature covers the graph or a superset of the view, leaving attribution, further credential validation and truth to separate checks #cite("ZKSPARQL-SECURITY").

== Link between a proof method and a profile <sec-issuance-link>

#rid("VCQ-ISS-4") For each credential the method MUST show that the evaluated quads equal the profile’s graph for an input whose issuer proof verifies, or a view of that graph. This procedure is the #dfn[issuance link].

#rid("VCQ-ISS-5") M MUST use the issuance profile’s conversion to RDF.

#rid("VCQ-ISS-6") Services and methods using JOSE or COSE keys MUST convert each Multikey according to Table 11. DecodeTrustList (@sec-operations) MUST assign `vcq:JoseCose` only to entries whose trust list describes the verification method as a Multikey.

= Input Dataset, Answers and the Statement <sec-semantics>

== Input dataset <sec-input>

*Definition 1 (input dataset).* C follows Order (@sec-operations) at H and witness order in @sec-statement. The profile of cᵢ yields graph Gᵢ and issuer IRI ιᵢ. Rename blank nodes injectively (distinct nodes stay distinct) and separately per credential to obtain graphs G′ᵢ with disjoint blank nodes. D consists of their RDF merge as its default graph, one named graph (gᵢ,G′ᵢ) per credential and the issuer graph (#rref("VCQ-DAT-3")). Each gᵢ is a fresh, distinct blank node. For n = 0 the default and issuer graphs are empty.

#rid("VCQ-DAT-1") Methods MUST evaluate Q on D. Patterns outside `GRAPH` match the default graph. `GRAPH ?g` ranges over credential and issuer graphs. Methods omitting the issuer graph MUST refuse queries reading it.

#rid("VCQ-DAT-2") Each gᵢ MUST equal `GraphName(request,entry,i)` for the selected entry (@sec-operations).

#rid("VCQ-DAT-3") The issuer graph `vcq:verifiedIssuers` MUST contain only verified-issuer triples (gᵢ, `vcq:verifiedIssuer`, ιᵢ), one per credential, preserving issuer IRI code points.

#rid("VCQ-DAT-4") Exact answers MUST account for whole graphs including unmatched triples. Methods MAY read a subset if the issuance link establishes that it suffices for the answer.

#rid("VCQ-DAT-5") H MUST select distinct credentials. Methods MUST establish distinctness and method Verify MUST reject repeats. For views, compare the underlying credentials. Two credentials are the same exactly when their issuer IRIs match and their converted graphs are isomorphic, regardless of profile or salt. Byte comparisons use RDFC-1.0 (#cite("RDF-CANON")) with SHA-256 regardless of the issuer’s hash. If a compared issuer proof value can vary between issuances of the same credential, M MUST state a sufficient issuer assumption and condition S1 (@sec-statement) on it. Methods MUST refuse combinations lacking both that assumption and an alternative check.

Distinctness for views depends on the underlying credential check and any stated issuer premise #cite("ZKSPARQL-SECURITY").

A #dfn[view dataset] follows Definition 1 with secured views. D′ #dfn[contains] the view dataset under σ exactly when all three conditions hold.

- The map σ sends blank nodes injectively to blank nodes, fixes IRIs and literals and acts componentwise on triple terms, triples, graphs and solutions.
- It maps the view dataset’s default graph into D′’s default graph.
- Each named graph (g,G) in the view dataset maps into a named graph (σ(g),G′) in D′ with σ(G) ⊆ G′, even for empty G.

== Answers <sec-answers>

*Definition 2.* An #dfn[answer] is any R that SPARQL 1.2 permits for Q on the active dataset after solution modifiers, ignoring blank-node labels. Evaluation uses implicit timezone `Z` (UTC) and #rref("VCQ-ANS-7"). Of the casts that #cite("SPARQL12-QUERY") §17.5 does not define, that of an `xsd:date` to `xsd:dateTime` raises an error, and `xsd:string` returns the lexical form of any literal whose datatype is neither in the casting table of §17.5 nor derived from `xsd:integer`, such as an `xsd:date` or a language-tagged string. Only the following cast, the following comparison and the extensions declared under #rref("VCQ-ANS-7") change SPARQL 1.2. The cast of an `xsd:double` to `xsd:float` is the conversion of #cite("IEEE754") from binary64 to binary32 that rounds to nearest, ties to even. The result keeps the sign of the operand, and magnitudes from 2¹²⁸ − 2¹⁰³ give an infinity. Pairs of `xsd:date` values compare for `= != < > <= >=` and `ORDER BY` by `op:date-equal` and `op:date-less-than` (#cite("XPATH-FUNCTIONS-31")).

#rid("VCQ-ANS-7") H, V and methods evaluating Q or specifying evaluation MUST recognize exactly `rdf:langString`, `xsd:string`, `xsd:boolean`, `xsd:decimal`, `xsd:integer` and its built-in derivatives (#cite("XMLSCHEMA11-2")), `xsd:float`, `xsd:double`, `xsd:dateTime` and `xsd:date`. All others, including `rdf:dirLangString` and `xsd:dateTimeStamp`, are unrecognized. M MAY declare two further extensions of Definition 2. In the operators `= != < > <= >=`, but not in `ORDER BY`, an `xsd:dateTimeStamp` literal compares as the `xsd:dateTime` literal with the same lexical form. A filter constant MAY be an `xsd:date` cast of a literal (#cite("XPATH-FUNCTIONS-31")).

For all RDF terms, the six comparison operators MUST use the most specific match in #cite("SPARQL12-QUERY") §§17.3 and 17.4.2.2 or Definition 2. An operator for a literal datatype applies only to well-typed literals of that type. The operators `=` and `!=` compare triple terms componentwise. Two `"NaN"^^xsd:double` operands compare unequal under `=` even inside triple terms. The fallback for `=` is `sameValue`, which `!=` negates. Here identical terms match and different term kinds never match. Distinct literals compare by value if both are well typed and recognized, raising an error otherwise. Unmatched `<`, `>`, `<=` and `>=` raise errors. `IN` and `NOT IN` use `=` including errors. Joins (including `VALUES`), `DISTINCT`, grouping and `MINUS` use term identity. Except as declared above, methods MUST NOT compare unrecognized literals by value. Methods MUST list and refuse unevaluated recognized cases under #rref("VCQ-ANS-6").

*Definition 3.* An #dfn[exact answer] answers Q on D when every Gᵢ is a whole credential graph.

*Definition 4.* A #dfn[contained result] R answers Q on the view dataset. For every D′ containing that dataset under σ, σ(R) answers Q on D′. The map σ replaces each blank node in R with its image.

*Definition 4a.* Let Q′ be Q without `LIMIT`. A nonempty result R of a SELECT or CONSTRUCT query consists of #dfn[authenticated matches] when the following holds for every D′ and σ such that D′ contains the view dataset under σ.

- For SELECT, σ(R) is a sub-multiset of the solutions in some answer to Q′ on D′.
- For CONSTRUCT, an injective map of blank nodes that agrees with σ on the blank nodes of the view dataset maps R into some answer to Q′ on D′.

With `LIMIT` ℓ, R also consists of, or is constructed from, exactly ℓ solutions of Q′ on the view dataset. No R exists if there are fewer. R does not show that further solutions are absent or that its rows come first under `ORDER BY`.

*Definition 5.* A query belongs to the #dfn[monotone fragment] exactly when its graph pattern’s #dfn[normalized translation] into SPARQL algebra matches pattern P below. Replace `ContextSolution` by the empty basic graph pattern Z, then each join with Z by its other operand. The pattern in `ASK {}` becomes Z.

```
P ::= BGP | Join(P,P) | Union(P,P) | Graph(t,P)
    | Filter(e,P) | Extend(P,v,e)
```

BGP is a basic graph pattern, t is an IRI or variable and v is the bound variable. Expressions e allow only variables, IRIs, literals and `= != < > <= >= && || !`.

*Monotonicity lemma.* If D′ contains the view dataset under σ, each solution μ of pattern P on that dataset maps to a solution σ(μ) on D′ (@sec-lemma-proof).

#rid("VCQ-ANS-1") H and methods MUST produce and AP MUST carry an exact answer, a contained result or authenticated matches.

#rid("VCQ-ANS-2") V and methods MUST accept contained results only for these monotone fragment queries without trailing `VALUES`.

- ASK has an empty `SolutionModifier` and returns true.
- `SELECT DISTINCT` projects variables or `*` and returns exactly ℓ distinct solutions. Its only modifier is `LIMIT` ℓ with ℓ ≥ 1.

#rid("VCQ-ANS-3") A method operating on views MUST prove only contained results or authenticated matches and MUST refuse requests carrying `inputCommitment`.

#rid("VCQ-ANS-4") H MAY choose any permitted answer including slice membership or, for authenticated matches, any R that satisfies Definition 4a. Methods MAY fix that choice. If so, M MUST declare the rule and H MUST follow it.

#rid("VCQ-ANS-5") H MUST refuse if no permitted result fits both `maxResultSize` and some entry’s request limits.

#rid("VCQ-ANS-6") Methods MUST NOT prove results outside Definition 2 or, for authenticated matches, Definition 4a. M MAY declare a closed list of exclusions and MUST then choose one scope below. An exclusion is a #dfn[credential exclusion] exactly when it depends on C alone. Every other exclusion is an #dfn[evaluation exclusion]. Prove preserves the order and errors of checks before evaluation. It MUST refuse credential exclusions with `RESULT_NOT_PROVABLE_ERROR` and otherwise MUST apply the table to the supplied R. For authenticated matches, an evaluation yields R if its solutions give R and R satisfies Definition 4a, and is excluded if its solutions outside the listed exclusions do not give R.

#table(columns: (auto,1fr,1fr),
  table.header[Scope and test][`RESULT_NOT_PROVABLE_ERROR` if][Else another error if],
  [Query cases (every evaluation)],[All evaluations are excluded, or some yield R and all that do are excluded],[No evaluation yields R],
  [Procedure cases (only if the method fixes the answer by one procedure, tested alone)],[The procedure is excluded],[The procedure produces another result],
)

== Issuer authentication <sec-issuer-auth>

#rid("VCQ-AUT-1") For every cᵢ, including credentials that contribute nothing to R, methods MUST establish all three conditions.

- Obtain succeeds under a profile named by a trust requirement.
- If the profile uses suite names, QR’s `cryptosuite` lists the record’s identifier.
- With an authorization set, the issuer, verification method and key match one entry covering the profile.

#rid("VCQ-AUT-2") For a trust-list reference, both services MUST check SHA-256 of the list bytes as received against `trustListDigest` before decoding and MUST NOT retrieve `trustListUrl` during Create or Verify (@sec-algorithms).

#rid("VCQ-AUT-3") Method proofs MUST bind any authorization set (@sec-binding).

#rid("VCQ-AUT-4") Under open issuers the method proof MUST bind n and, in order, each issuer IRI, verification method IRI, key and signed message. Methods MAY bind directly or, if equal keys imply equal issuers and verification methods, through one digest.

#rid("VCQ-AUT-5") Under open issuers V MUST examine each record’s issuer and verification method after method verification. V MUST confirm assertion authority for the verification method, key and controller through the issuer’s controlled identifier document, then apply its acceptance policy to every issuer.

#rid("VCQ-AUT-6") Each authorized verification method IRI MUST map to one key and issuer. Services MUST fail on inconsistent lists.

== Signature modes <sec-modes>

*Table 5. Issuer signature checks*

#table(columns: (auto,1fr),
  table.header[Mode][Evidence for V],
  [`vcq:hidden`],[A proof of knowledge of a signature, an in-circuit check or equivalent evidence],
  [`vcq:revealed`],[Issuer signatures in records or in the method proof],
)

#rid("VCQ-MOD-1") In hidden mode the method proof MUST establish the validity of each issuer signature. H and the method MUST keep those signatures secret from V. When the method exposes claims only through R, H and the method MUST also conceal signed messages, holder keys and signatures, status indices and snapshots, each credential’s authorization entry and the presence of properties read by checks, except as implied by QR, public configuration data, R and acceptance. Otherwise M MUST declare each further value that V sees (#rref("VCQ-MTH-5") item 6).

#rid("VCQ-MOD-2") In revealed mode V MUST verify each issuer signature against the key and message fixed by the method evidence, which consists of records or is checked directly by method Verify. M MAY specify direct checks for an entry with an authorization set, and then for every credential.

- With records the method proof MUST establish the S1 correspondence between C and the records (@sec-statement).
- With direct checks AP MUST omit `revealedSignature`. The method proof carries credentials, secured views, or one signed message and signature per credential. It MUST establish that bare messages are the signed messages of C, one each.

#rid("VCQ-MOD-3") Each method specifies which claims V sees and who evaluates Q (#rref("VCQ-MTH-5")). When V evaluates Q over complete profile inputs, method Verify MUST run Obtain per credential or secured view, build D, evaluate Q and accept only results of the stated kind (S3). For other representations evaluated by V, M MUST specify a substitute check establishing S1–S4 on views with their actual terms.

== Credential checks <sec-credential-checks>

#rid("VCQ-CHK-1") Methods MUST derive checks solely from QR and establish every requested check for each applicable credential, even if it contributes nothing to R.

#rid("VCQ-CHK-2") Checks read root properties in the whole graph. Methods MUST refuse credentials with excess values for properties read. View methods MUST refuse checks unless M shows how the proof establishes all values of each such property.

#rid("VCQ-CHK-3") With `holderBinding`, each covered root MUST have exactly one `cred:credentialSubject` with exactly one `cred:confidenceMethod` value. That node has type `sec:Multikey` and one `sec:publicKeyMultibase` (#cite("VC-CONFIDENCE-METHOD")). For each distinct key byte string, the method proof MUST establish exactly one holder signature verifying under that key over the full request digest h in an encoding the method reserves for this purpose. M MUST argue that acceptance implies access to each signature, with an error bound and #rref("VCQ-MTH-6") assurance.

#rid("VCQ-CHK-4") A snapshot digest MUST fix the URL, purposes, bitstring and its length. With `statusPolicy`, every `cred:credentialStatus` entry on the root MUST be a `status:BitstringStatusListEntry` with exactly one value for each of `status:statusListCredential`, `status:statusListIndex` (a nonnegative integer written as a decimal string) and `status:statusPurpose` (revocation or suspension). Each entry permits at most one `status:statusSize` value, either `"1"^^xsd:integer` or `"1"^^<https://www.w3.org/2001/XMLSchema#integer>` (credentials context). Each entry MUST match a snapshot whose digest `acceptedSnapshot` lists, with the same URL, the entry’s purpose among its purposes, a bitstring longer than the index and a zero bit at that index. The leftmost bit has index 0.

#rid("VCQ-CHK-5") For a requested status check, methods MUST accept missing root status entries only if `allowMissingStatus` is true.

#rid("VCQ-CHK-6") Before listing a digest, V MUST validate the status list credential under #cite("VC-BITSTRING-STATUS-LIST"), including the minimum number of entries, and MUST approve the snapshot’s age under its own policy.

#rid("VCQ-CHK-7") With `validityTime` T, each root MUST have at most one value each for `cred:validFrom` and `cred:validUntil` (`xsd:dateTime` per #rref("VCQ-DOC-10")). The start is `validFrom` or, if absent, the issuer record’s `created`. Methods MUST require the start to fall at or before T. Any `validUntil` MUST be at or after T and any issuer record `expires` strictly after T. For this check they MUST refuse missing starts and unrepresentable times.

#rid("VCQ-CHK-8") With `earliestCreated`, each issuer record’s `created` MUST be at or after that instant. Methods MUST refuse credentials lacking it for this check.

== Statement and relation <sec-statement>

*Table 6. Public statement x*

#table(columns: (auto,auto,1fr),
  table.header[Field][Source][Content],
  [`request`],[Stored QR],[h, Q, accepted profiles and identifiers, `maxResultSize`, checks],
  [`entry`],[Stored QR],[Method IRI, verification key, parameters],
  [`policy`],[Stored QR, `trustListContent`],[Resolved policy],
  [`inputCommitment`],[AP],[k],
  [`result`],[AP],[Bytes of R’s canonical encoding (the #dfn[canonical result]) (@sec-canonical-result)],
  [`signatureMode`],[AP],[Selected mode],
  [`revealedRecords`],[AP],[The records in index order, each without `signatureValue`, `publicKey` and `controller`, or an empty sequence when AP omits `revealedSignature`],
  [`resultKind`],[Entry, mode],[ResultKind output],
)

Compare statements field by field, using h for `request`. The witness w contains C, profile inputs, any salt s and check inputs including holder signatures and snapshots.

*Definition 6.* The #dfn[relation] ℛ(x,w) holds exactly when S1–S4 hold on the same C.

- *S1 Authentic.* #rref("VCQ-DAT-5") and #rref("VCQ-AUT-1") hold. When #rref("VCQ-PRE-5") requires records, they correspond one to one with credentials. Record i projects the issuer record of cᵢ per #rref("VCQ-PRE-5"), #rref("VCQ-PRE-6") and Table 6.
- *S2 Committed.* Commit yields k for the committed data of C under the stated policy and mode, using the salt s if present.
- *S3 Answered.* `result` canonically encodes some R of the stated kind. Exact answers satisfy Definition 3. Contained results require secured views throughout C and satisfy Definition 4 and #rref("VCQ-ANS-2"). Authenticated matches require secured views throughout C and satisfy Definition 4a.
- *S4 Checked.* R fits `maxResultSize`, C and D fit request limits and every requested check passes.

*Definition 7.* Fix a stored QR and its selected entry. A key is #dfn[honest] if an oracle generates it, keeps it secret and, on the adversary’s inputs, issues credentials and its suite’s registry states (issuer keys) or signs (holder keys). The adversary (@sec-adversaries) owns the other keys, may present for other stored requests and outputs AP. The #dfn[extractor] X is the one that the method’s soundness premise assumes. From x and the adversary’s code, randomness and oracle replies it returns the witness (for attested evaluation, the attested run’s input) or ⊥. It may rewind the adversary and rerun it from an earlier point with the same randomness, passing its new queries to the oracles. Its output w is #dfn[genuine] if, in the run that output AP:

- (a) each credential or view that S1 attributes to an honest issuer key has the proof instants and, up to isomorphism, the graph or (for a view) a subgraph of a credential that the key’s oracle issued;
- (b) holder signatures over h (#rref("VCQ-CHK-3")) under honest keys sign inputs that their oracles signed, and w holds no honest holder key’s secret;
- (c) V approved AP’s trust list and w’s status snapshots under their digests;
- (d) with `inputCommitment`, the witness of each earlier accepted presentation with the same k is ⊥ or has the committed data of w up to blank-node renaming.

#dfn[False acceptance] (E) occurs when V accepts x, and ℛ(x,w) fails or w = ⊥ (E#sub[ℛ]), or w is not genuine (E#sub[gen]).

#rid("VCQ-STM-1") M MUST argue service soundness. Fix the stored QR and let a named adversary (@sec-adversaries) choose AP freely. M MUST bound the probability of E (Definition 7) under its assumptions. For assumed steps, the security table (#rref("VCQ-MTH-7")) MUST cite an inequality naming the adversary, event, parameters and each assumed error term, possibly symbolic. Without a bound M MUST declare this requirement unmet, or state that it makes no claim under it, per configuration and adversary.

#rid("VCQ-STM-2") M MUST establish both completeness outcomes for every x and w meeting these premises.

- Supports and EstablishKey succeed for the request and entry at the prover and verifier component. Both implement the listed mode, configuration, query form, policy form, profiles in C and requested checks together. They agree on ResultKind and use contexts matching the declared digests.
- ℛ(x,w) holds. Build admits C’s credentials, Order returns C for the mode and no credential exclusion applies. With an agreed commitment, C, s and k match the agreement.
- The method accepts the canonical form underlying `result`. R follows #rref("VCQ-ANS-4"). An evaluation outside #rref("VCQ-ANS-6") exclusions yields R, using the fixed procedure for procedure cases. Proof size and execution meet their limits.

*Proof outcome.* If the method’s premises hold and the prover is available with any required #dfn[release approval], Prove yields a proof that method Verify accepts. The prover withholds this approval (the output of `decide` at Create 11) from V.

*Service outcome.* Create yields an AP that V accepts for the same stored request under these conditions.

- H chooses x and w at Create 4–9 with the necessary inputs. Both services’ limits admit QR, the work and AP.
- QR satisfies #rref("VCQ-REQ-24") and AP fits `maxPresentationBytes`.
- The history policy and holder approve, both components are available and the method’s premises hold.
- Create finishes by `validUntil`. Verify 5 and Accept run within the validity window.
- The store confirms consumption of an unused challenge. Any required issuer decision accepts all issuers.

Every evaluation producing or verifying R, including attested evaluation, MUST evaluate patterns and expressions per Definition 2 and #rref("VCQ-ANS-7"). M MUST assign each credential exclusion to exactly one Create step (@sec-alg-create), either 6 (Order or Derive), 8 or 12 (Prove). M MUST list cases it can neither prove nor exclude as stated assumptions (#rref("VCQ-MTH-6")). Additional evidence premises MAY concern only availability, format, clock readings, age and validity.

#rid("VCQ-STM-3") M MUST specify Commit’s ordered projection of C, each omission, all inputs in order, mode dependence, coverage (whole or view), every hash that encodes or digests the committed data and any salt’s length, encoding and admissible values. Commit MUST limit request-derived inputs to the resolved policy, accepted profiles and identifiers, and parameters.

== Binding <sec-binding>

A method proof #dfn[binds] a field if any two method Verify calls accepting identical proof bytes agree on it except with probability at most the method’s stated bound. The same procedure may check different keys, each call with its own x, request and entry. #dfn[Public inputs] are the values against which the proof system verifies a proof.

#rid("VCQ-STM-4") A method proof MUST bind every field of x. M MUST justify each with #rref("VCQ-MTH-6") assurance, precisely state assumed encoding and digest properties, identify dependent steps and declare this requirement unmet for each unjustified field.

Binding requires one public input sequence per accepted proof, injective statement encoding and collision resistance (@sec-premises) for every compressing digest #cite("ZKSPARQL-SECURITY").

#rid("VCQ-STM-5") V MUST reconstruct all Table 6 fields sourced from stored QR using that request, selecting the entry matching the proof’s method IRI.

#rid("VCQ-STM-6") Methods MAY bind directly or through one digest if method Verify recomputes every bound value from x. They MAY expose values determined by request and result.

= Proof Methods <sec-methods>

== Identification <sec-method-id>

#rid("VCQ-MTH-1") A method MUST have an IRI. M MAY offer configurations. If M offers a choice, `parameters` MUST name accepted configurations. The proof MUST bind the chosen configuration. Changed verifier checks MUST use a new IRI or configuration name.

== Operations <sec-operations>

Every operation takes the request and entry first. A #dfn[derivation plan] (plan) selects credentials and disclosures per view. When using time or local trust, method Verify takes a #dfn[verifier environment] comprising declared local state and a separate `now()` reading at Verify 13 in the method’s format.

*Table 7. Proof method operations* (all except GraphName can fail)

#table(columns: (auto,1fr,auto,1fr),
  table.header[Operation][Further inputs][Output][Purpose],
  [Supports],[Any declared holder admission inputs],[ok],[Check capabilities],
  [EstablishKey],[—],[ok],[Check key and parameters enforce statement],
  [ResultKind],[Mode],[Exact, contained or authenticated matches],[Determine guarantee or refuse mode],
  [DecodeTrustList],[`trustListContent` bytes],[Authorization set],[Interpret list],
  [Order],[Mode, admitted credentials],[C],[Assign indices],
  [GraphName],[Index i],[Blank node],[Name graph],
  [Derive],[Mode, policy, credential or held view, plan],[Secured view],[Produce view],
  [Commit],[Resolved policy, mode, C, s or absent],[k],[Fix input],
  [EncodeResult],[Canonical result],[Method value],[Encode public input if needed],
  [Prove],[x, w, any release approval],[Method proof],[Show witness exists],
  [Verify],[x, method proof, applicable environment],[ok],[Check proof],
)

#rid("VCQ-MTH-2") M MUST define each applicable operation as an algorithm with named inputs, output and errors. Supports MUST return ok exactly when the method supports Q, the policy form, bounds and requested checks with at least one listed mode and one named profile. At H success also requires the declared inputs to meet admission conditions. Derive or Order failure MUST raise `CREDENTIAL_NOT_ADMITTED_ERROR`.

#rid("VCQ-MTH-3") Method Verify MUST return ok only when the proof and preceding service checks establish ℛ(x,w) for the extractor output w of Definition 7, under declared assumptions and except with the error bounded under #rref("VCQ-STM-1"), independently of the later issuer decision. Where M makes no claim under, or declares unmet, #rref("VCQ-STM-1"), the error is that of the bound M assumes.

#rid("VCQ-MTH-4") Methods MAY exchange messages during proving and verification. M MUST then define the channel, messages, extra session state for Prove and Verify, and `proofValue` contents. The #dfn[transcript] (ordered messages) MUST bind h.

#rid("VCQ-MTH-10") EncodeResult, if used, MUST depend only on the request, entry and canonical result. For a fixed request and entry, M MUST show with #rref("VCQ-MTH-6") assurance that EncodeResult is injective over the canonical results that method Verify accepts. Method Verify MUST recompute it from x. M MUST specify the error on failure at each call in evaluation, Prove or Verify.

== Declaration <sec-declaration>

#rid("VCQ-MTH-5") M MUST be published at a stable URL with these declarations.

#table(columns: (auto,1fr),
  table.header[Item][Required declaration],
  [1],[Method IRI and proof kind],
  [2],[Verifiers (anyone with x or only the participating verifier)],
  [3],[Supported SPARQL version, forms, patterns, functions, operators, datatypes, value spaces, modifiers and #rref("VCQ-ANS-6") exclusions and, for authenticated matches, the queries for which M establishes Definition 4a],
  [4],[Result kind per entry and mode],
  [5],[Cryptographic assumptions, setup or hardware vendor and measured program trusted by V],
  [6],[Which claims V sees, who evaluates Q, what V learns beyond x and all observations with their #rref("VCQ-MTH-11") classes],
  [7],[Compatibility table, issuance links, conversion context digests and, per entry in revealed mode, records or direct checks (#rref("VCQ-MOD-2"))],
  [8],[Credential order, graph names, #rref("VCQ-DAT-5") check and coverage (whole or view)],
  [9],[Issuer key types, supported checks, trust-list encoding and size limit, snapshot digest definition],
  [10],[`verificationKey` encoding, parameter members and defaults, configurations, request limits fixed by the version and key establishment],
  [11],[Fixed choices among answers and canonical forms],
  [12],[Ordered public inputs, byte order, canonical forms and location of the statement digest in signed attestations],
  [13],[Commit computation per #rref("VCQ-STM-3")],
  [14],[`proofValue` encoding and maximum size],
  [15],[Whether the proof shows that the prover held credentials after request creation and whether acceptance implies access to hidden issuer signatures],
  [16],[Arguments for #rref("VCQ-STM-1"), #rref("VCQ-STM-2") and #rref("VCQ-STM-4") with assurance per step],
  [17],[Input limits before expensive work],
)

#rid("VCQ-MTH-6") M MUST label each argument step with one assurance level below and condition each property on its tested or assumed steps.

#table(columns: (auto,1fr),
  table.header[Assurance][Evidence],
  [Proved],[A mechanized or published proof with its theorem, scope and assumptions],
  [Proved within bounds],[The same evidence plus the bound],
  [Tested],[A named exhaustive, differential or conformance test and its configuration],
  [Assumed],[A premise awaiting proof or testing],
)

M MUST list every assumed step as a stated assumption in its Security Considerations.

#rid("VCQ-MTH-7") M MUST include Security Considerations and Privacy Considerations stating properties, assumptions and assurance per configuration and adversary (@sec-adversaries). M MUST tabulate properties in rows with classical and quantum columns per configuration. Each cell reports success, dependence on named assumptions or failure, with reason, reference and assurance. M MUST supply test vectors for every operation.

#rid("VCQ-MTH-11") For each configuration, signature mode and policy form, M MUST list and classify all AP observations except R, including proof length and key identifiers (`kid`). M MUST locate each in Table 3 or the decoded method proof’s contents or encoding and classify each verification method IRI separately from its potentially shared key.

M MUST classify observations as #dfn[recurring] (potentially identifying holders or credentials) unless it establishes one of these cases with #rref("VCQ-MTH-6") assurance.

- A #dfn[request-determined] value depends only on QR and the configuration.
- Each AP draws #dfn[fresh] values anew from stated distributions. Given configurations, requests and results, the joint distribution across all presentations is independent of the producing holders, credentials and other withheld values.
- Only values from the two preceding cases and R determine the value.

Agreed commitments and H’s choices among multiple entries or modes always count as recurring. M MAY assume a value is request-determined only if a cited specification or the method’s implementation fixes it. M MUST NOT omit observations by assumption. Methods MAY pad to QR-fixed lengths. Only configurations without recurring observations are #dfn[unlinkable]. M MUST label others linkable in the security table and Privacy Considerations.

== In-proof hash functions <sec-in-proof-hash>

An #dfn[in-proof hash] is the registered function a configuration uses for the digests in #rref("VCQ-HASH-1"). #rref("VCQ-DOC-9"), issuer suites and proof systems govern their own hashes including key and transcript hashes.

#table(columns: (auto,1fr,1fr),
  table.header[Identifier][Function on bytes b][Output],
  [`urn:sparq:vcq:hash:sha-256`],[SHA-256(b)],[32 bytes],
  [`urn:sparq:vcq:hash:poseidon2-bn254`],[`B(VCQDIGST,b)` (#enc("ENC-9"), #cite("ZK-TERM-ENCODINGS") Table 4)],[Unsigned big-endian field element, 32 bytes],
)

#rid("VCQ-HASH-1") M MUST list each digest its in-proof hash computes and define one #dfn[byte construction] (ordered tags, salts, lengths and data) per digest. Each offered function MUST hash those bytes with one permitted exception. For Poseidon2, M MAY define a #dfn[field construction] using #enc("ENC-9") `P` on BN254 scalar field elements in an arithmetic circuit. Its inputs MUST be its domain label (#esec("sec-enc-terminology"), #enc("ENC-11")) followed by the salts, lengths and data of the byte construction in their order there, without tags. Data MUST be packed injectively. A salt MUST be packed injectively or taken as an unsigned big-endian integer modulo the field order, and M MUST then state the entropy that remains. The output MUST be the field element as 32 unsigned big-endian bytes.

With injective packing and collision resistance, binding covers ordered data and only the residue of reduced salt #cite("ZKSPARQL-SECURITY").

#rid("VCQ-HASH-2") An entry’s #dfn[effective in-proof hash] is `parameters.inProofHash`, defaulting to `urn:sparq:vcq:hash:sha-256`. Methods offering multiple in-proof hashes MUST accept this member. Methods and selected configurations MUST use the effective hash, including in parameter comparisons. The proof MUST bind it. Digest (@sec-alg-digest) covers the received entry.

#rid("VCQ-HASH-3") Both services MUST deny admission for `inProofHash` values outside the registry version they implement. Security claims cover registered values only.

== Compatibility table <sec-compat>

#rid("VCQ-MTH-8") M MUST supply one compatibility table with a row per profile and identifier that it supports. Separate columns MUST show policy forms and modes. M MUST state that it supports no other Table 4 row. M MUST name a report of its implementations and vectors, which MUST cover only those existing at publication.

== Conformance of an implementation <sec-method-conformance>

#rid("VCQ-MTH-9") M MUST define conformance relative to the method IRI, parameters, x and proof representation. Conforming prover outputs pass Verify. Conforming verifier components return ok exactly when Verify does in the same environment.

== Method selection <sec-method-selection>

This section is non-normative.

V screens public prerequisites before listing entries. Query shape only narrows the candidates. Eligible entry and mode pairs pass Create 3–4. Under #rref("VCQ-ALG-15"), H’s policy selects among pairs for which no eligible alternative discloses strictly less. Compare actual disclosures, including those declared under #rref("VCQ-MTH-5"). Treat them as equal only if indistinguishable given QR, R, listed keys, profiles and schemas.

Selection using private data can reveal a predicate absent from R #cite("ZKSPARQL-SECURITY").

= Algorithms <sec-algorithms>

== Conventions <sec-alg-conventions>

Digest, Validate, Admit, Policy, Build, Create, Result, Records and Verify denote the next nine algorithms in order. Method Verify denotes Table 7’s operation. Here `request` is QR parsed with h, `entry` one of its entries and `methods` the implemented methods. Each failure has one step and error type. The first failure stops execution and propagates unchanged unless overridden.

#rid("VCQ-ALG-1") Services MUST return a permitted output or error for every input. All explicit choices qualify. Services MAY reorder work while preserving outcomes and calling `decide`, the issuer decision and the store only when specified.

== Compute Request Digest <sec-alg-digest>

#rid("VCQ-ALG-2") h MUST equal the 32-byte digest from `Digest(requestBytes,limits)`. The default error is `MALFORMED_REQUEST_ERROR`.

+ Decode UTF-8 and parse JSON per #rref("VCQ-DOC-1"). Excess nesting raises `RESOURCE_LIMIT_ERROR`.
+ Require #rref("VCQ-DOC-2") and #rref("VCQ-DOC-4").
+ Require successful `toRdf` conversion with Convert 2 options and only #rref("VCQ-DOC-3") contexts.
+ Require #rref("VCQ-DOC-5").
+ Apply #rref("VCQ-DOC-12").
+ Canonicalize by RDFC-1.0 with SHA-256. Excess work raises `RESOURCE_LIMIT_ERROR`.
+ Serialize canonical N-Quads in UTF-8.
+ Return the parsed request and h, the SHA-256 digest of the bytes from step 7.

== Validate Query Request <sec-alg-validate>

#rid("VCQ-ALG-3") Services MUST run `Validate(requestBytes,limits)` on each QR sent or answered. Services MUST limit request bytes, JSON nesting, query length and depth, canonicalization work and credential context count and size.

+ If the request exceeds the byte limit, raise `RESOURCE_LIMIT_ERROR`.
+ Obtain the request and h from `Digest(requestBytes,limits)`.
+ Raise `MALFORMED_REQUEST_ERROR` for violations of #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-10"), #rref("VCQ-DOC-13"), `vcqsh:QueryRequestShape` or conditions decidable from QR in #rref("VCQ-REQ-12")–#rref("VCQ-REQ-14") and #rref("VCQ-REQ-16")–#rref("VCQ-REQ-24"). For trust requirements, check only duplicates under #rref("VCQ-DOC-13") here.
+ Exceeding query limits raises `RESOURCE_LIMIT_ERROR`. A SPARQL 1.2 parse failure or violation of #rref("VCQ-REQ-4")–#rref("VCQ-REQ-6") or #rref("VCQ-REQ-25") raises `INVALID_QUERY_ERROR`.
+ Apply these three tests in order.
  + Require one `type` string per trust requirement, all naming the same Table 2 form. Otherwise raise `UNSUPPORTED_ISSUER_POLICY_ERROR`.
  + Raise `MALFORMED_REQUEST_ERROR` for violations of `vcqsh:TrustRequirementShape`, #rref("VCQ-REQ-10"), #rref("VCQ-REQ-11") or the remaining trust rules in #rref("VCQ-DOC-13"). Under #rref("VCQ-DOC-13") alone, defer presence, count and JSON kind checks for `trustListUrl` and `trustListDigest`.
  + Raise `UNSUPPORTED_ISSUER_POLICY_ERROR` for an unsupported form or a violation of `vcqsh:IssuerPolicyShape`, #rref("VCQ-REQ-8"), #rref("VCQ-REQ-9") or #rref("VCQ-ISS-3").
+ Return the request and h.

== Admit Proof Method Entry <sec-alg-admit>

+ In `Admit(request,entry,methods)` raise `PROOF_METHOD_NOT_ADMITTED_ERROR` if `entry.method` is absent from `methods` or #rref("VCQ-HASH-3") fails.
+ Run Supports with applicable holder inputs. Raise `UNSUPPORTED_CREDENTIAL_CHECK_ERROR` if Supports fails on a credential check, `RESOURCE_LIMIT_ERROR` if M declares that error for the failure and `PROOF_METHOD_NOT_ADMITTED_ERROR` otherwise.
+ Run EstablishKey. Failure raises `VERIFICATION_KEY_MISMATCH_ERROR`.
+ Return ok.

== Resolve Issuer Policy <sec-alg-policy>

#rid("VCQ-ALG-4") Both services MUST run `Policy(request,entry,trustListContent)` to obtain the resolved policy with each authorization entry carrying its trust requirement’s profiles. Failure raises `ISSUER_POLICY_ERROR`.

+ For a trust-list reference, require `trustListContent` to be present and within the method’s size limit. Require the digest match in #rref("VCQ-AUT-2"), then require `DecodeTrustList(request,entry,trustListContent)` to succeed. Require a nonempty authorization set satisfying #rref("VCQ-AUT-6") and return it.
+ For open issuers, require `trustListContent` to be absent and return `open`.
+ For listed keys, require `trustListContent` to be absent. Return one entry per verification method `id`, combining profiles from every requirement listing it.

== Build Input Dataset <sec-alg-dataset>

#rid("VCQ-ALG-5") H and methods constructing D MUST use `Build(request,entry,policy,mode,credentials)`. Supply secured credentials or views with profile IRIs and, under open issuers, Multikeys. Steps 1–2 fail with `CREDENTIAL_NOT_ADMITTED_ERROR`.

+ Under open issuers require one key per Multikey `id`. For each credential require a profile named by a trust requirement. Run Obtain with `keyFor` using authorized keys or, under open issuers, supplied keys. Require #rref("VCQ-AUT-1"). If `ResultKind(request,entry,mode)` is exact, require `whole` coverage.
+ Require one issuer per verification method. Set C to `Order(request,entry,mode,credentials)`. Reject duplicate credentials under #rref("VCQ-DAT-5"), using the method’s check for views.
+ Assemble D per Definition 1, renaming blank nodes and applying GraphName per index. Raise `BOUND_EXCEEDED_ERROR` if C, any graph or D exceeds request limits.
+ Return C, D and issuer records in C order.

== Create Answer Presentation <sec-alg-create>

#rid("VCQ-ALG-7") H SHOULD track answered queries across verifiers and SHOULD refuse requests whose combined results would exceed the holder’s disclosure policy.

#rid("VCQ-ALG-8") Before release, H MUST show the holder the domain, query, result, signature mode, visible claims and other declared disclosures. H MUST release AP only with holder approval covering AP and all disclosures, individually or by prior rule.

#rid("VCQ-ALG-9") When H chooses the credentials, it SHOULD draw a fresh salt per AP.

#rid("VCQ-ALG-15") H SHOULD choose a least-disclosing eligible pair at step 4 (@sec-method-selection) and SHOULD rank by cost only among such pairs.

#rid("VCQ-ALG-6") H MUST return Create’s `presentationBytes` or refuse with its error. Create takes `requestBytes`, `limits`, `methods`, `held` (secured credentials or views with profile IRIs and issuer Multikeys), optional `trustList` bytes, `checkInputs` (H’s signing function and snapshots), `history`, the current instant `now`, `decide` (approval or refusal of a proposed release) and optional `agreed` credentials and salt.

+ Obtain the request and h from Validate.
+ If `now` exceeds `validUntil`, raise `REQUEST_EXPIRED_ERROR`.
+ Run Admit on each entry and keep only those that pass. If none remain, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Choose credentials from `held`. With `inputCommitment`, use the `agreed` credentials (#rref("VCQ-REQ-20")) or raise `INPUT_COMMITMENT_MISMATCH_ERROR` if the agreement is missing. Choose a remaining entry and listed mode that support the profiles and pass ResultKind. A view method MAY search candidate credentials for a derivation plan, testing each pair against candidate profiles and retaining a plan or failure per pair. If QR lists `reuseMode`, select `freshProof`. If no pair qualifies, raise `NO_ACCEPTABLE_PROOF_METHOD_ERROR`.
+ Set `policy` to `Policy(request,entry,trustList)`.
+ A view method raises `RESULT_NOT_PROVABLE_ERROR` if planning failed for the chosen pair. Otherwise it replaces each selected credential with `Derive(request,entry,mode,policy,credential,plan)` without retesting the plan, using held views where admitted. Run Build on the views or, for other methods, the selected credentials.
+ Run requested checks on each applicable cᵢ using `checkInputs`. Make each holder signature with the supplied function over the method’s encoding (#rref("VCQ-CHK-3")). Failure raises `CREDENTIAL_CHECK_FAILED_ERROR`.
+ Choose R over D per #rref("VCQ-ANS-4") and a canonical `form` of R that the method accepts. The method MAY compute k here with step 9’s salt. Compare k with `inputCommitment` only at step 9. Raise
  - `RESULT_NOT_PROVABLE_ERROR` for a credential exclusion assigned here, evaluation exclusions preventing R, a contained result failing #rref("VCQ-ANS-2"), authenticated matches without an R satisfying Definition 4a, or a CONSTRUCT graph that is empty or contains triple terms or base directions,
  - `BOUND_EXCEEDED_ERROR` for a result above `maxResultSize`,
  - `RESOURCE_LIMIT_ERROR` for excess work canonicalizing the graph,
  - `PROOF_CREATION_ERROR` for other evaluation failures.
+ Omit s for unsalted methods. Otherwise use the agreed salt if fixed, or draw a fresh random salt from the admissible values. Set k to `Commit(request,entry,policy,mode,C,s)`. With `inputCommitment`, failure or mismatch raises `INPUT_COMMITMENT_MISMATCH_ERROR`. Other failure raises `PROOF_CREATION_ERROR`.
+ Where required, project each issuer record per #rref("VCQ-PRE-5")–#rref("VCQ-PRE-7").
+ Apply any history policy. Call `decide` per #rref("VCQ-ALG-8") for AP or a rule covering possible Prove evidence. Either refusal raises `CONSENT_REFUSED_ERROR`. Retain the approval.
+ Construct w and build x with the canonical result of `form`. Obtain `methodProof` from `Prove(request,entry,x,w)` with any required approval. Raise `RESULT_NOT_PROVABLE_ERROR` for #rref("VCQ-ANS-6") refusal or no proof for R, `BACKEND_UNAVAILABLE_ERROR` for an unreachable prover and `PROOF_CREATION_ERROR` for other failures including approval failures.
+ Assemble AP per Table 3 with h, k, the selected mode, `form` and any applicable records, trust list and reuse mode. Include the method IRI, QR challenge and domain, and `methodProof` as `proofValue` in the proof.
+ Exceeding `maxPresentationBytes` after serialization raises `BOUND_EXCEEDED_ERROR`. Disclosure outside step 11’s approval raises `CONSENT_REFUSED_ERROR`.
+ Return the serialized AP.

== Check Result <sec-alg-result>

#rid("VCQ-ALG-10") AP results MUST be canonical per @sec-canonical-result. V MUST run `Result(request,entry,presentation,limits)`. Steps 1–2 fail with `RESULT_FORM_ERROR`.

+ For SELECT or ASK require `result` and forbid `resultGraph`. Check canonical members, variables, term encodings and blank-node labels. Check row order when Q has no `ORDER BY`, or when every `ORDER BY` condition is a variable in `vars` and M declares no order of its own (@sec-canonical-result). Otherwise S3 establishes the order.
+ For CONSTRUCT forbid `result` and require `resultGraph` satisfying #rref("VCQ-PRE-3") and a named graph linked by `vcq:resultGraph`.
+ If the result exceeds `maxResultSize`, raise `RESULT_SIZE_ERROR`.
+ Run ResultKind for the selected mode. Raise `SIGNATURE_MODE_ERROR` for an unsupported mode and `RESULT_KIND_ERROR` for a contained result failing #rref("VCQ-ANS-2").
+ Run CanonicalResult (@sec-canonical-result). Excess work canonicalizing the graph raises `RESOURCE_LIMIT_ERROR`. Return canonical bytes and result kind.

== Check Revealed Signature Records <sec-alg-records>

+ In `Records(request,entry,policy,presentation)`, the default error is `REVEALED_SIGNATURE_ERROR`. In hidden mode or when M declares that `entry` uses direct checks under #rref("VCQ-MOD-2"), require `revealedSignature` to be absent and return an empty sequence.
+ If `revealedSignature` is absent, return an empty sequence. Extra record or Multikey members or a record’s `issuer` with an authorization set raise `MALFORMED_PRESENTATION_ERROR`. Check records and nested Multikeys for shape, members, kinds, spellings and distinct messages per #rref("VCQ-DOC-13") and #rref("VCQ-PRE-5"). Under open issuers also check #rref("VCQ-PRE-6"), including `Multikey` spelling and consistency per `id`. For m records require each index from 0 through m−1 once, then sort by index.
+ For each record require an implemented `securingMechanism` named by a trust requirement and supporting revealed records with defined `signedMessage` and `signatureValue`. Require `cryptosuite` to identify a suite or algorithm of that profile and, for suite names, to appear in QR’s `cryptosuite`. With an authorization set, require an entry authorizing the `verificationMethod` IRI for that profile and use its key. Under open issuers, use the Multikey’s key. If its Multikey holds only a digest, require `publicKey`, check it as #rref("VCQ-PRE-5") states and use it as the key. Otherwise `publicKey` raises `MALFORMED_PRESENTATION_ERROR`. Require `signatureValue` to verify over `signedMessage` with that key, the identifier’s algorithm and the profile’s key checks. For Merkle and Columns use Signature Verification from #cite("ZK-MERKLE-CRYPTOSUITE") MRK-49 and #cite("ZK-COLUMNAR-CREDENTIALS") COL-24 respectively.
+ Return the ordered records.

== Verify Answer Presentation <sec-alg-verify>

#rid("VCQ-ALG-11") V MUST run Verify on each AP and MUST accept results only when `verified` is true. Verify takes the #cite("VC-DATA-MODEL-2.0") mechanism inputs `inputMediaType` and `inputData` (received AP media type and bytes), `storedRequest`, `limits`, `methods`, a clock `now()` and a challenge store `store` (@sec-alg-accept). For open issuers, supply `controllerDocuments` mapping each issuer IRI to the controlled identifier document V obtained and an `issuerDecision` function that accepts or rejects the ordered records.

#{
  set text(size: 8pt)
  table(columns: (auto,1fr,auto),
    table.header[Step][Instruction][Error on failure],
    [1],[Require `inputMediaType` to equal `application/vp`.],[`MALFORMED_PRESENTATION_ERROR`],
    [2],[Obtain the request and h from `Digest(storedRequest,limits)`. Require `inputData` to fit `maxPresentationBytes`.],[Digest error or, for excess size, \ `PRESENTATION_SIZE_ERROR`],
    [3],[Run Digest 1–4 on AP. Check #rref("VCQ-DOC-6"), #rref("VCQ-DOC-8"), #rref("VCQ-DOC-13") (defer record interiors and the `signatureMode` lexical form), #rref("VCQ-PRE-8"), #rref("VCQ-PRE-10") (partition, graph names and blank nodes only), #rref("VCQ-PRE-11"), REQUIRED Table 3 members and the exact pair of `type` values.],[`MALFORMED_PRESENTATION_ERROR` \ (including all Digest failures)],
    [4],[Match `requestDigest` to h.],[`REQUEST_DIGEST_MISMATCH_ERROR`],
    [5],[Require `now()` within the validity window.],[`VALIDITY_WINDOW_ERROR`],
    [6],[Require `proof.challenge` to match QR’s `challenge`, then `proof.domain` to match QR’s `domain`.],[`INVALID_CHALLENGE_ERROR` \ then `INVALID_DOMAIN_ERROR`],
    [7],[Select the entry whose `method` equals `proof.proofMethod`. Require V to implement that method.],[`PROOF_METHOD_NOT_ACCEPTED_ERROR`],
    [8],[If QR contains `inputCommitment`, require the same value in AP.],[`INPUT_COMMITMENT_MISMATCH_ERROR`],
    [9],[Set `policy` to the output of Policy with AP’s `trustListContent`.],[Policy error],
    [10],[Require QR to list AP’s exact `signatureMode` term.],[`SIGNATURE_MODE_ERROR`],
    [11],[Set `records` to `Records(request,entry,policy,presentation)`.],[Records error],
    [12],[Obtain `result` and `kind` from `Result(request,entry,presentation,limits)`.],[Result error],
    [13],[Form x per Table 6. Run method `Verify(request,entry,x,proofValue)` with any applicable environment.],[`BACKEND_UNAVAILABLE_ERROR` if unreachable, `RESOURCE_LIMIT_ERROR` at a limit that M declares, otherwise `METHOD_PROOF_ERROR`],
    [14],[Under open issuers establish #rref("VCQ-AUT-5") authority via `controllerDocuments`, then require `issuerDecision(records)` to accept.],[`ISSUER_DECISION_ERROR`],
    [15],[Run `Accept(store,challenge,validFrom,validUntil)` with QR values.],[Accept error],
    [16],[Return success per @sec-verification-result.],[—],
  )
}

#rid("VCQ-ALG-12") Without `inputCommitment` in QR, an accepted answer that depends on absent data describes D alone. The verifier SHOULD NOT infer completeness unless it trusts the holder to include all relevant credentials. V SHOULD forward `agreed` and `resultKind` with R.

== Accept <sec-alg-accept>

#rid("VCQ-ALG-13") V MUST accept only when Accept returns ok, at most once per challenge across instances. The shared durable store has a nondecreasing clock and an initially empty set U of used challenges. The store MUST run Accept atomically at one clock reading t.

+ If t is outside the window, leave U unchanged and raise `VALIDITY_WINDOW_ERROR`.
+ If U contains the challenge, leave U unchanged and raise `CHALLENGE_REPLAY_ERROR`.
+ Add the challenge to U and return ok.

On store failure or an unconfirmed outcome, V MUST reject with `CHALLENGE_STORE_ERROR`. Each later call uses the state the store then holds. The store MAY discard entries once its clock passes their `validUntil`.

#note[Application conformance checks (#cite("VC-DATA-MODEL-2.0") §7.1) leave the store unchanged.]

== Processing errors <sec-errors>

#rid("VCQ-ALG-14") Error IRIs append the name to `https://w3id.org/sparq/vcq#` except for DI’s `sec:INVALID_CHALLENGE_ERROR` and `sec:INVALID_DOMAIN_ERROR`. Services and methods MUST use the specified type (Table 8). Services informing peers MUST report only the type. H MAY report `CONSENT_REFUSED_ERROR` for any error from Create 4–14.

= Security Considerations <sec-security>

This section is non-normative.

#cite("ZKSPARQL-SECURITY") gives the supporting arguments.

== What an accepted presentation establishes <sec-sec-established>

Acceptance supports S1–S4 under the method’s assumptions and error bound. Concluding that a party actually signed requires evidence of signature access.

Under the holder-binding assumptions, someone used each covered subject key after request creation, regardless of who delivered AP.

== Absence of data <sec-sec-cwa>

All credential checks can pass over zero credentials.

== Replay <sec-sec-replay>

Replay resistance requires binding h and STORE (@sec-premises).

== Request integrity <sec-sec-request>

Only the carrying protocol (@sec-carrying) authenticates the request sender to H.

== Verification keys <sec-sec-keys>

The listed key determines which computation V accepts.

== Issuer policy <sec-sec-policy>

Open issuers need authenticated controller documents. Merged issuer triples cannot establish attribution alone.

== Issuance profiles <sec-sec-issuance>

The profile determines which graph a signature authenticates.

== Resource limits <sec-sec-limits>

Limit inputs before expensive work and monitor canonicalization throughout.

== Contexts <sec-sec-context>

Fixed contexts determine how signed JSON maps to RDF.

== RDF 1.2 and SPARQL 1.2 <sec-sec-rdf12>

Check the declared query version and fragment before updating evaluators.

== Adversary models <sec-adversaries>

A classical adversary runs probabilistic polynomial-time computations on classical computers. A quantum adversary also has a large fault-tolerant quantum computer and, for privacy attacks, may record presentations now and analyse them later.

== Algorithm agility <sec-sec-agility>

V withdraws a profile, suite, method or configuration by omitting it from requests. Generic attack costs are estimates. Each salted commitment construction needs separate analysis.

== Shared premises <sec-premises>

#cite("ZKSPARQL-SECURITY") estimates classical and quantum attack costs for #link("../zksparql-security/#sec-sec-hash")[hashes] and #link("../zksparql-security/#sec-sec-groups")[groups].

Collision resistance makes finding distinct inputs with equal outputs infeasible. Preimage resistance makes finding an input for a given output infeasible. Random oracles assign independent uniform outputs consistently, allowing quantum queries in superposition.

#prem("CR-SHA256") and #prem("CR-SHA384") assume SHA-256 and SHA-384 collision resistance respectively.

#prem("CR-P2") and #prem("PRE-P2") assume collision and preimage resistance respectively for Poseidon2 (#enc("ENC-9") `P`) including `poseidon2-bn254`.

#prem("RF-SHA256") and #prem("RF-P2") model SHA-256 and #enc("ENC-9") `P` as random oracles, assuming independent secret single-use salts with high residual entropy for hiding.

#prem("EUF-CMA") means existential unforgeability under chosen-message attack. Given the public key and signatures on messages of its choice, an efficient adversary has only a negligible chance of forging a valid signature on a new message. #prem("MLD") targets it for ML-DSA-44 against both adversaries (category 2, #cite("FIPS204")).

#prem("KS") (knowledge soundness) requires efficient witness extraction from efficient successful provers except with the allowed probability (knowledge error).

A discrete logarithm is the scalar that generates an element from a known base. The following premises give no quantum guarantee.

#table(columns: (auto,1fr),
  table.header[Hardness premise][Group and scope],
  [#prem("DL-Ed25519")],[Ed25519 base point’s prime-order subgroup, with strict verification subject to premise DLE of #cite("ZK-MERKLE-CRYPTOSUITE")],
  [#prem("DL-P256"), #prem("DL-P384")],[P-256 and P-384 under respective ECDSA assumptions],
  [#prem("DL-BJJ")],[Baby Jubjub prime-order subgroup, with unforgeability of #sig("SIG-1") assumed under premise DLB of #ssec("sec-sig-premises")],
  [#prem("DL-BLS12")],[BLS12-381 groups, CoreSign unforgeability assumed (#cite("CFRG-BBS"))],
  [#prem("DL-BN254")],[BN254 groups, no quantum KS guarantee from #cite("KZG") or #cite("GROTH16")],
)

#prem("ZK") permits simulation without w. Stored proofs stay private against later quantum analysis under perfect or statistical zero knowledge, or under computational zero knowledge whose assumptions hold against quantum adversaries.

#prem("STORE") assumes single acceptance across instances and restarts (#rref("VCQ-ALG-13")), separately from request binding.

= Privacy Considerations <sec-privacy>

This section is non-normative.

#cite("ZKSPARQL-SECURITY") gives the supporting arguments.

== What a presentation exposes <sec-priv-exposed>

V learns R, k, the method, any trust list, the signatures or other evidence in Table 5, the claims specified by M and, with a singleton authorization set, the issuer.

== Reusable evidence <sec-priv-reusable>

Reusable evidence lets others check issuer-signed data across request digests. A new proof still requires the method’s witness.

== Correlation <sec-priv-correlation>

In revealed mode the issuer signatures link presentations of the same credential. Beyond R only unlinkable configurations meet #cite("VC-DATA-MODEL-2.0") §5.7 (#rref("VCQ-MTH-11")). This excludes revealed mode, agreed or unsalted commitments, reused salts and recurring proof or attestation values.

== Consent <sec-priv-consent>

Review under #rref("VCQ-ALG-8") reveals identifiers a join would disclose.

== Query history <sec-priv-history>

Cross-verifier history exposes cumulative inferences and holder activity.

== Choice of proof method and mode <sec-priv-choice>

The holder can refuse any offer after reviewing the signatures and claims each method would expose.

== Third parties <sec-priv-third>

Answers can expose others’ claims. Controller lookups can signal credential use.

== Errors <sec-priv-errors>

Error types can reveal credential information.

== Retention <sec-priv-retention>

Retain only the application decision and challenge state where sufficient.

= Internationalization Considerations <sec-i18n>

This section is non-normative.

#rref("VCQ-DOC-11") governs code points and tags. Convert 4 and Create 8 govern base directions.

#counter(heading).update(0)
#set heading(numbering: "A.1")

= Vocabulary and context <sec-vocab-defs>

The `vcq:` vocabulary defines every Table 9 term in RDF. The QR context maps the terms in Tables 9 and 10 except `proof` and `VerifiablePresentation`, which the credentials context defines. `resultGraph` has no container. `QueryAnswerProof` scopes `proofPurpose`, `proofMethod`, `challenge`, `domain` and `proofValue`.

#rid("VCQ-VOC-1") Documents MUST use these IRIs and datatypes. VO MUST keep the content served at the QR context URL byte-identical after publication.

#{
  set text(size: 8pt)
  table(columns: (1fr,),
    table.header[Context URL and SHA-256],
    [`https://w3id.org/sparq/vcq/v1` \ `be3d60c24a2e3e6e82fa72941813b90194c1232b3726531f07d8d760af38a69f`],
    [`https://www.w3.org/ns/credentials/v2` \ `59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734`],
  )
}

#rid("VCQ-VOC-2") Each vocabulary term SHOULD dereference to its RDF description.

The files `methods.json`, `requirements.json` and `parameters/*.schema.json` under `https://w3id.org/sparq/vcq/` describe the methods and requirements for software. They are non-normative, and the specifications govern where a file differs.

== Error types <sec-error-types>

*Table 8. Error types*

#{
  set text(size: 8pt)
  table(columns: (auto,1fr,auto),
    table.header[Type][Raising steps][Side],
    [`RESOURCE_LIMIT_ERROR`],[Digest 1, 6, Validate 1, 4, Admit 2, Create 8, Result 5 and Verify 13],[Both],
    [`MALFORMED_REQUEST_ERROR`],[Digest 1–5 and Validate 3, 5],[Both],
    [`INVALID_QUERY_ERROR`],[Validate 4],[Both],
    [`UNSUPPORTED_ISSUER_POLICY_ERROR`],[Validate 5],[Both],
    [`PROOF_METHOD_NOT_ADMITTED_ERROR`],[Admit 1–2],[Both],
    [`UNSUPPORTED_CREDENTIAL_CHECK_ERROR`],[Admit 2],[Both],
    [`VERIFICATION_KEY_MISMATCH_ERROR`],[Admit 3],[Both],
    [`REQUEST_EXPIRED_ERROR`],[Create 2],[H],
    [`NO_ACCEPTABLE_PROOF_METHOD_ERROR`],[Create 3–4],[H],
    [`ISSUER_POLICY_ERROR`],[Policy 1–3],[Both],
    [`CREDENTIAL_NOT_ADMITTED_ERROR`],[Obtain, Build 1–2, Derive, Order],[H],
    [`CREDENTIAL_CHECK_FAILED_ERROR`],[Create 7],[H],
    [`BOUND_EXCEEDED_ERROR`],[Build 3, Create 8, 14],[H],
    [`RESULT_NOT_PROVABLE_ERROR`],[Create 6, 8, 12],[H],
    [`INPUT_COMMITMENT_MISMATCH_ERROR`],[Create 4, 9 and Verify 8],[Both],
    [`CONSENT_REFUSED_ERROR`],[Create 11, 14],[H],
    [`PROOF_CREATION_ERROR`],[Create 8–9, 12],[H],
    [`BACKEND_UNAVAILABLE_ERROR`],[Create 12 and Verify 13],[Both],
    [`MALFORMED_PRESENTATION_ERROR`],[Verify 1, 3 and Records 2],[V],
    [`PRESENTATION_SIZE_ERROR`],[Verify 2],[V],
    [`REQUEST_DIGEST_MISMATCH_ERROR`],[Verify 4],[V],
    [`VALIDITY_WINDOW_ERROR`],[Verify 5 and Accept 1],[V],
    [`INVALID_CHALLENGE_ERROR`],[Verify 6],[V],
    [`INVALID_DOMAIN_ERROR`],[Verify 6],[V],
    [`PROOF_METHOD_NOT_ACCEPTED_ERROR`],[Verify 7],[V],
    [`SIGNATURE_MODE_ERROR`],[Verify 10 and Result 4],[V],
    [`REVEALED_SIGNATURE_ERROR`],[Records 1–3],[V],
    [`RESULT_FORM_ERROR`],[Result 1–2],[V],
    [`RESULT_SIZE_ERROR`],[Result 3],[V],
    [`RESULT_KIND_ERROR`],[Result 4],[V],
    [`METHOD_PROOF_ERROR`],[Verify 13],[V],
    [`ISSUER_DECISION_ERROR`],[Verify 14],[V],
    [`CHALLENGE_REPLAY_ERROR`],[Accept 2],[V],
    [`CHALLENGE_STORE_ERROR`],[Accept (failure or unconfirmed outcome)],[V],
  )
}

Retry can succeed after `BACKEND_UNAVAILABLE_ERROR` or an early `VALIDITY_WINDOW_ERROR`. Other failures repeat for identical inputs, choices and state, including clock readings, local trust material and component availability.

== Terms <sec-vocab-terms>

*Table 9. Local `vcq:` names*

#table(columns: (auto,1fr),
  table.header[Kind][Local names],
  [Classes],[QueryRequest, QueryAnswerPresentation, QueryAnswerProof, TrustRequirement, TrustListReference, OpenIssuers, IssuerKeys, NativeIssuerKey, RegistryIssuerKey, SignatureMode, ReuseMode, IssuanceProfile, ProcessingError],
  [Signature modes],[hidden, revealed, reserved disclosed],
  [Reuse modes],[freshProof, reserved linkedReuse and unlinkedReuse],
  [Proof purpose],[queryAnswer],
  [Issuance profiles],[DataIntegrityRdfc, DataIntegrityJcs, DataIntegritySd, JoseCose, MerkleRoot, Columns, reserved VcSdJwt and SdJwtVc],
  [Trust frameworks],[reserved TrustedList, FederationTrustAnchor, RecognitionCredential and TrustFramework],
  [Request properties],[query, trustedIssuers, securingMechanism, issuer, trustListUrl, trustListDigest, registryRoot, registryEpoch, registrySize, registrySignature, signatureMode, reuseMode, proofMethod, method, verificationKey, parameters, maxPresentationBytes, maxResultSize, inputCommitment, holderBinding, statusPolicy, acceptedSnapshot, allowMissingStatus, validityTime, earliestCreated],
  [Presentation properties],[requestDigest, inputCommitment, signatureMode, reuseMode, revealedSignature, credentialIndex, securingMechanism, issuer, signedMessage, signatureValue, publicKey, trustListContent, result, resultGraph, proofMethod],
  [Input dataset],[verifiedIssuers, verifiedIssuer],
  [Error types],[Table 8 except DI errors (@sec-errors)],
)

*Table 10. Reused names*

#table(columns: (auto,1fr),
  table.header[Source][Terms],
  [`sec:` #cite("VC-DATA-INTEGRITY")],[verificationMethod, cryptosuite, challenge, domain, proofValue, proofPurpose, proof],
  [`sec:` #cite("CID")],[Multikey, controller, publicKeyMultibase],
  [`cred:` #cite("VC-DATA-MODEL-2.0")],[validFrom, validUntil, VerifiablePresentation],
)

== Verification result <sec-verification-result>

#table(columns: (1fr,1fr,1fr),
  table.header[Verify output][Success][Failure],
  [`verified`],[true],[false],
  [`verifiedDocument`],[AP without proof],[null],
  [`mediaType`],[`application/vp`],[null],
  [`errors`],[`[]`],[List containing only the raised type],
  [`warnings`],[`[]`],[`[]`],
  [`agreed`],[Whether QR contains `inputCommitment`],[null],
  [`authorizationSet`],[Resolved set unless issuers are open],[null],
  [`acceptedRecords`],[Revealed signature records under open issuers],[null],
  [`query`, `checks`],[Query and required checks from stored QR],[null],
  [`result`, `resultKind`],[R and its kind],[null],
  [`proofMethod`, `policyForm`],[Method IRI and issuer policy form],[null],
)

The first three rows give #cite("VC-DATA-MODEL-2.0") status, document and media type. An error type can supply `ProblemDetails.type`. The result omits `controller` and `controlledIdentifierDocument` because the presentation proof names no verification method.

== Canonical result <sec-canonical-result>

Under #rref("VCQ-ALG-10"), ASK contains only `"head":{}` and `boolean`. SELECT contains only `head` (sole member `vars`) and `results` (sole member `bindings`). List variables once in `head.vars` by first SELECT occurrence, using expression aliases. For `SELECT *`, sort in-scope names by code point.

In `bindings`, give one #cite("SPARQL12-RESULTS-JSON") object per solution with exactly one member per bound variable. Omit `datatype` for `xsd:string`. Use lowercase language tags. Label blank nodes `b0`, `b1`, … by first occurrence, visiting rows in order, variables in `vars` order and triple components in subject, predicate, object order.

#dfn[Canonical term order] ranks blank nodes, IRIs, literals then triple terms. Within kinds compare canonical N-Triples (#cite("RDF12-N-TRIPLES")) by code point with empty blank-node labels and no IRI UCHAR escapes.

#dfn[Value order] ranks unbound values, blank nodes, IRIs by IRI string code points, literals by group, then triple terms. Groups 1–6 require lexical validity.

#table(columns: (1fr,1fr),
  table.header[Group][Order within each group],
  [1. Numeric except NaN],[Exact mathematical value from `-INF` to `INF`],
  [2–5. `xsd:string`, `xsd:boolean`, `xsd:dateTime`, `xsd:date` respectively],[Definition 2 `<`],
  [6. `rdf:langString`],[Lexical form then tag by code point],
  [7. Others],[Canonical term order, also for unordered literals],
)

Compare triple terms recursively by value order (subject, predicate, object), breaking ties by canonical term order. Value order agrees with every pair ordered by #cite("SPARQL12-QUERY").

For #dfn[canonical row order], compare successive `ORDER BY` values by value order in each condition’s direction. On ties or without `ORDER BY`, compare cells in `vars` order by canonical term order, unbound first. Remaining ties differ only in blank nodes and permit any order. For queries with `ORDER BY`, M MAY declare another order under #rref("VCQ-ANS-4"), which MUST agree with every pair of solutions that #cite("SPARQL12-QUERY") orders.

#dfn[CanonicalResult] returns JCS bytes for canonical SELECT and ASK results. For CONSTRUCT, the canonical form is `resultGraph`. CanonicalResult lowercases its language tags, treats it as the default graph and returns RDFC-1.0 canonical N-Quads in UTF-8.

== Key conversion <sec-key-conversion>

*Table 11. Key conversion* (#rref("VCQ-ISS-6")). The JSON Web Key (JWK) and COSE columns give `kty`, `crv` and the coordinates.

#{
  set text(size: 9pt)
  table(columns: (auto,1fr,1fr,1fr,auto),
    table.header[Type][After the type’s Multikey header (#cite("CID"))][JWK][COSE (#cite("RFC9053"))][JOSE, COSE],
    [Ed25519],[32 bytes],[OKP, Ed25519, x (32 bytes) #cite("RFC8037")],[OKP, Ed25519, x (32 bytes)],[EdDSA, −8],
    [P-256],[Compressed point],[EC, P-256, x,y #cite("RFC7518")],[EC2, P-256, x,y],[ES256, −7],
    [P-384],[Compressed point],[EC, P-384, x,y #cite("RFC7518")],[EC2, P-384, x,y],[ES384, −35],
  )
}

Use fixed curve lengths for coordinates and unpadded base64url for JWKs. Key type fixes the curve for EdDSA, −8, −7 and −35, retained despite deprecation (#cite("RFC9864")).

== Shapes <sec-shapes>

The vocabulary and #link("https://w3id.org/sparq/vcq/shapes")[SHACL graph] are normative. A #dfn[shape] constrains RDF nodes by property counts, datatypes, node kinds and values. Closed shapes allow only listed properties. Conformance requires #cite("SHACL") §3.5 to return true for the object or document root against its shape. A #dfn[property shape] constrains values along a path (§2.3). Each Table 1 row tests QR against its property shape.

For SHACL, omit QR’s root `id` to give a blank root. Retain key identifiers so equal identifiers share a node. Digest and #rref("VCQ-DOC-13") use the original. For AP, union all graphs except the result graph. `vcqsh:IssuerPolicyShape` applies `vcqsh:TrustRequirementShape` per requirement. JSON rules and algorithms govern per-object key limits, lexical forms, kinds, duplicates, arrays, names, context placement, request dependencies and cryptography.

Property tables use direct `sh:property` constraints in `sh:order` with descriptions from `sh:description`. `vcqsh:TrustListReferencePolicyShape` also constrains the URL and digest. The `id` identifies the node. Table 1 gives the `cryptosuite` condition under Level. Table 3 and the record table give presence conditions under Description. Verify handles unassigned Table 3 checks.

#table(columns: (auto,1fr),
  table.header[Table values][Corresponding types or node kinds],
  [String, non-negative integer, time, boolean],[`xsd:string`, `xsd:nonNegativeInteger`, `xsd:dateTime` (#rref("VCQ-DOC-10")), `xsd:boolean`],
  [Byte string, cryptosuite name, JSON value],[`sec:multibase`, `sec:cryptosuiteString`, `rdf:JSON`],
  [IRI, object],[`sh:IRI`, `sh:BlankNode` or `sh:BlankNodeOrIRI` per shape],
)

*Nested request shapes*

#shape-table("vcqsh:IssuerKeysShape", "vcqsh:TrustListReferenceShape", "vcqsh:OpenIssuersShape",
  "vcqsh:MultikeyShape", "vcqsh:NativeIssuerKeyShape", "vcqsh:RegistryIssuerKeyShape",
  "vcqsh:ProofMethodEntryShape", "vcqsh:HolderBindingShape", "vcqsh:StatusPolicyShape")

*Nested presentation shapes*

#shape-table("vcqsh:RevealedSignatureRecordShape", "vcqsh:QueryAnswerProofShape")

= Examples <sec-examples>

This section is non-normative.

== A request with listed keys <sec-ex-over18>

`…` abbreviates a value. `query` holds Q (@sec-overview) with prefixes. The method is illustrative.

```json
{
  "@context": "https://w3id.org/sparq/vcq/v1",
  "type": "QueryRequest",
  "query": "PREFIX cred: <https://www.w3.org/2018/credentials#>\nPREFIX vdl: <https://w3id.org/vdl#>\n… ASK {\n  GRAPH ?credential {\n …",
  "trustedIssuers": [
    {
      "type": "IssuerKeys",
      "securingMechanism": [
        "DataIntegrityRdfc"
      ],
      "issuer": "https://www.mcw.gov.cy/mcw/rtd/",
      "verificationMethod": [
        {
          "id": "https://www.mcw.gov.cy/mcw/rtd/keys#2026",
          "type": "Multikey",
          "controller": "https://www.mcw.gov.cy/mcw/rtd/",
          "publicKeyMultibase": "z6Mk…"
        }
      ]
    }
  ],
  "cryptosuite": [
    "eddsa-rdfc-2022"
  ],
  "signatureMode": [
    "hidden"
  ],
  "holderBinding": {},
  "proofMethod": [
    {
      "method": "https://method.example/proof/v1",
      "verificationKey": "uYc9B…",
      "parameters": {
        "maxCredentials": 4
      }
    }
  ],
  "maxPresentationBytes": 2000000,
  "maxResultSize": 1,
  "challenge": "u3Jd8…",
  "domain": "x509_san_dns:venue.example",
  "validFrom": "2026-12-13T10:00:00Z",
  "validUntil": "2026-12-13T10:05:00Z"
}
```

```json
{
  "@context": ["https://www.w3.org/ns/credentials/v2",
               "https://w3id.org/sparq/vcq/v1"],
  "type": ["VerifiablePresentation", "QueryAnswerPresentation"],
  "requestDigest": "uVt2c…",
  "inputCommitment": "uq0Lx…",
  "signatureMode": "hidden",
  "result": {"head": {}, "boolean": true},
  "proof": {
    "type": "QueryAnswerProof",
    "proofPurpose": "queryAnswer",
    "proofMethod": "https://method.example/proof/v1",
    "challenge": "u3Jd8…",
    "domain": "x509_san_dns:venue.example",
    "proofValue": "uAAEC…"
  }
}
```

The statement x uses the stored QR, its sole entry, the listed key, k, the canonical Boolean, hidden mode, the method’s result kind and no records. The witness w holds one licence, its issuer proof, the salt and a holder signature over encoded h. Under the method’s assumptions, acceptance supports the qualifying birth date and use of the subject’s key #cite("ZKSPARQL-SECURITY").

== A request over an agreed dataset <sec-ex-agreed>

A lender lists the bank key and fixes statements with `"inputCommitment":"uvJ…"`.

```sparql
PREFIX ex: <https://bank.example/terms#>
ASK { GRAPH ?s {
  ?payment a ex:Payment .
  ?payment ex:status ex:Returned .
} }
```

An accepted `false` with the same k rules out matching returned payments in the agreed statements.

== Open issuers in revealed mode <sec-ex-open>

This record supports V’s `OpenIssuers` decision.

```json
{
  "revealedSignature": [
    {
      "credentialIndex": 0,
      "issuer": "https://university.example/",
      "securingMechanism": "DataIntegrityRdfc",
      "cryptosuite": "eddsa-rdfc-2022",
      "verificationMethod": {
        "type": "Multikey",
        "id": "https://university.example/keys#1",
        "controller": "https://university.example/",
        "publicKeyMultibase": "z6Mk…"
      },
      "signedMessage": "uAX…",
      "signatureValue": "uQ7…"
    }
  ]
}
```

== A trust-list reference and credential checks <sec-ex-checks>

```json
{
  "trustedIssuers": [{
    "type": "TrustListReference",
    "securingMechanism": ["DataIntegrityRdfc", "MerkleRoot"],
    "trustListUrl": "https://registry.example/issuers.bin",
    "trustListDigest": "uP7mA…"
  }],
  "cryptosuite": ["eddsa-rdfc-2022", "eddsa-sha256-merkle-2026"],
  "statusPolicy": {
    "acceptedSnapshot": ["uJ9x1…"],
    "allowMissingStatus": false
  },
  "validityTime": "2026-12-13T10:00:00Z",
  "earliestCreated": "2026-01-01T00:00:00Z"
}
```

= Test-vector index <sec-vectors>

This section is non-normative.

Vector files are JSON keyed to requirement identifiers. Only *Evaluation* and *Result forms* have partial vectors in #link("https://w3id.org/sparq/vcq/vectors/index.json")[index.json]. Request, presentation and shape tests remain pending (#cite("ZKSPARQL-IMPL")).

*Table 12. Vector sets and coverage*

#table(columns: (auto,1fr),
  table.header[Set][Exercises],
  [Request digest],[#rref("VCQ-ALG-2")],
  [Request validation],[groups DOC and REQ],
  [Entry listing],[#rref("VCQ-REQ-15")],
  [Evaluation],[#rref("VCQ-REQ-5"), #rref("VCQ-ANS-7")],
  [Issuance],[group ISS],
  [Result forms],[#rref("VCQ-ALG-10"), #rref("VCQ-PRE-3"), #rref("VCQ-ANS-2")],
  [Status],[#rref("VCQ-CHK-4")],
  [Validity],[#rref("VCQ-CHK-7")],
  [String comparison],[#rref("VCQ-DOC-11")],
  [Revealed records],[#rref("VCQ-PRE-5"), #rref("VCQ-PRE-6")],
  [Verification order],[#rref("VCQ-ALG-11"), #rref("VCQ-DOC-13")],
  [Creation order],[#rref("VCQ-ALG-5"), #rref("VCQ-ALG-6"), #rref("VCQ-ANS-6"), #rref("VCQ-DAT-5")],
  [Acceptance],[#rref("VCQ-ALG-13")],
)

= Requirement index <sec-req-index>

*Table 13. 124 active requirements by class* (@sec-conformance)

#{
  set text(size: 9pt)
  let ids(group, ..numbers) = numbers.pos().map(n => rref("VCQ-" + group + "-" + str(n))).join(", ")
  table(columns: (auto,1fr),
    table.header[Class][Applicable requirements],
    [QR],[#ids("DOC",1,2,4,5,6,8,9,10,12,13), #ids("REQ",1,3,4,5,6,7,8,9,10,11,12,13,14,16,17,18,19,20,21,22,23,24,25), #ids("ISS",3), #ids("VOC",1)],
    [AP],[#ids("DOC",1,2,4,5,6,8,9,12,13), #ids("PRE",1,2,3,5,6,7,8,10,11), #ids("MOD",2), #ids("ANS",1), #ids("ALG",10), #ids("VOC",1)],
    [V],[#ids("CNF",1,2), #ids("DOC",1,3,4,5,7,9,11,13), #ids("REQ",2,3,15,17,18), #ids("PRE",4,9,10,11), #ids("ISS",1,3,6), #ids("ANS",2,7), #ids("AUT",2,5,6), #ids("MOD",2), #ids("CHK",6), #ids("STM",5), #ids("HASH",3), #ids("ALG",1,2,3,4,10,11,12,13,14)],
    [H],[#ids("CNF",1,2), #ids("DOC",1,3,4,5,7,9,11,13), #ids("REQ",3,20), #ids("PRE",4,7,11), #ids("ISS",1,3,6), #ids("DAT",5), #ids("ANS",1,4,5,7), #ids("AUT",2,6), #ids("MOD",1), #ids("HASH",3), #ids("ALG",1,2,3,4,5,6,7,8,9,14,15)],
    [M],[#ids("DOC",5,11), #ids("ISS",1,4,5,6), #ids("DAT",1,2,3,4,5), #ids("ANS",1,2,3,4,6,7), #ids("AUT",1,3,4), #ids("MOD",1,2,3), #ids("CHK",1,2,3,4,5,7,8), #ids("STM",1,2,3,4,6), #ids("MTH",1,2,3,4,5,6,7,8,9,10,11), #ids("HASH",1,2), #ids("ALG",5,14)],
    [IP],[#ids("ISS",2)],
    [VO],[#ids("CNF",3), #ids("VOC",1,2)],
  )
}

= Carrying protocols <sec-carrying>

This section is non-normative.

The carrying protocol authenticates V under `domain`, protects both documents and delivers the exact AP bytes as `application/vp`. For embedded JSON, it defines how to recover or serialize AP bytes for `maxPresentationBytes`. The #cite("OPENID4VP") #link("../zksparql-answers-oid4vp/")[mapping] uses `nonce` for challenge and `client_id` or `origin:` plus the Digital Credentials API origin for domain.

= Proof method specifications <sec-method-specs>

This section is non-normative.

The specifications below define the methods. #cite("ZKSPARQL-IMPL") reports implementation status.

#{
  set text(size: 9pt)
  table(columns: (1fr,1fr,1fr),
    table.header[Method or extension][Unmet or not claimed][Security table],
    [#link("../zksparql-circuit-method/#sec-circ-config")[Circuit Proof Method]],[#rref("VCQ-STM-1") and #rref("VCQ-STM-4") (quantum)],[#link("../zksparql-circuit-method/#sec-circ-pq")[Tables 9 and 10]],
    [#link("../zksparql-circuit-opened-scans/#sec-os-opened")[Opened Scans extension for the indexed Merkle member]],[As for the Circuit Proof Method],[#link("../zksparql-circuit-opened-scans/#sec-os-security")[Security considerations] (provisional)],
    [#link("../zksparql-query-plan/#sec-plan-bytes")[Query plans of the Circuit Proof Method] #cite("ZKSPARQL-QUERY-PLAN")],[—],[#link("../zksparql-query-plan/#sec-plan-security")[Security considerations]],
    [#link("../zksparql-zkvm-method/#sec-zkvm-queries")[zkVM Proof Method]],[#rref("VCQ-STM-1") (quantum, and open issuers without a bound on accepted keys)],[#link("../zksparql-zkvm-method/#sec-zkvm-pq")[Table 13] (provisional)],
    [#link("../zksparql-zkrdf-method/#sec-zkrdf-methods")[zkRDF Proof Methods]],[#rref("VCQ-STM-1") (quantum)],[#link("../zksparql-zkrdf-method/#sec-zkrdf-table")[Table 15]],
    [#link("../zksparql-disclosure-methods/#sec-disc-queries")[Disclosure Proof Methods (full and selective)]],[#rref("VCQ-STM-1") (quantum)],[#link("../zksparql-disclosure-methods/#sec-disc-sec-table")[Table 7]],
    [#link("../zksparql-exact-method/#sec-exact-declaration")[Exact Proof Method]],[#rref("VCQ-STM-1"), #rref("VCQ-STM-2") and #rref("VCQ-STM-4") (no claim)],[#link("../zksparql-exact-method/#sec-exact-security")[Security considerations]],
    [#link("../zksparql-exact-pq-method/#sec-pqx-declaration")[Post-Quantum Exact Proof Method]],[As for the Exact Proof Method],[#link("../zksparql-exact-pq-method/#sec-pqx-security")[Security considerations] (provisional)],
    [#link("../zk-columnar-credentials/#sec-col-link")[Exact Proof Method, linkable (`compact:v3`)]],[As for the Exact Proof Method],[#link("../zk-columnar-credentials/#sec-col-security")[Security considerations] (provisional)],
    [#link("../zksparql-tee-method/#sec-tee-platforms")[Trusted Execution Proof Method]],[#rref("VCQ-STM-1") (quantum)],[#link("../zksparql-tee-method/#sec-tee-pq")[Table 9]],
  )
}

= Revision history <sec-revisions>

This section is non-normative.

The 14 December 2026 rewrite supersedes the 10 October draft and incorporates the 16 December decisions on Definition 5, #rref("VCQ-REQ-25"), #rref("VCQ-ANS-6"), #rref("VCQ-ANS-7"), #rref("VCQ-STM-1"), #rref("VCQ-STM-2"), #rref("VCQ-STM-4"), #rref("VCQ-MTH-6"), #rref("VCQ-MTH-11"), #rref("VCQ-ISS-6"), #rref("VCQ-PRE-11"), STORE and the profile labels.

The 24 December 2026 revision retired the `disclosed` signature mode, allowed direct signature checks in revealed mode (#rref("VCQ-MOD-2")) and added authenticated matches (Definition 4a). The context URL stays the same because `revealed` still means that V checks the issuer signatures itself. Only methods that declare direct checks omit the records, and a request selects such a method by its IRI.

It also added the issuer key types of #rref("VCQ-REQ-10") under the same context URL, since no term changed meaning and the URL is not registered before this revision. On 28 December 2026 `publicKey` (#rref("VCQ-PRE-5")) joined that context for the same reason. Services that pin the older context bytes refuse the new terms.

= Proof of the monotonicity lemma <sec-lemma-proof>

This section is non-normative.

Under #rref("VCQ-ANS-2") a true ASK or full DISTINCT slice remains an answer in every containing dataset under the same blank-node map (proof in #cite("ZKSPARQL-SECURITY")).

= Profile algorithms <sec-profile-algorithms>

== Data Integrity with RDF canonicalization <sec-profile-rdfc>

+ Require the credential’s `proof` to be one map containing exactly `type` DataIntegrityProof, a `cryptosuite` from the `vcq:DataIntegrityRdfc` row (#cite("VC-DI-EDDSA") or #cite("VC-DI-ECDSA") on P-256 or P-384), `verificationMethod`, `proofPurpose` assertionMethod, `proofValue` and optional `created` (`xsd:dateTimeStamp` lexical form).
+ Set `verificationMethod` to `proof.verificationMethod`. Require `keyFor(verificationMethod)` to supply a suite-compatible `publicKey` (#enc("ENC-12") for Ed25519).
+ Require `verified` true from Verify Proof. Apply Convert 2’s lexical rule and loader. Supply `publicKey` wherever the suite retrieves a key. Convert language tags to lowercase before canonicalization. The proof configuration is the proof without `proofValue`, plus the credential’s `@context`. For `ecdsa-rdfc-2019` hash the Proof Configuration output and verify with proof options.
+ Return the document quads passed to canonicalization as `signedQuads`, `verifiedDocument` as payload, the signed bytes from Table 4 for the document without `proof` as `signedMessage`, decoded `proof.proofValue` as `signatureValue`, any `proof.created` instant, whole coverage and the suite identifier.

== Data Integrity with JSON canonicalization <sec-profile-jcs>

Apply @sec-profile-rdfc steps 1–4 with `eddsa-jcs-2022` Verify Proof and JCS, omitting RDF conversion and `signedQuads`. For documents with `@context`, require the suite-added `proof.@context` at step 1 as a prefix of the document’s `@context`. Replace the latter with that prefix. Build the configuration from proof options.

== Data Integrity with selective disclosure <sec-profile-sd>

+ Apply @sec-profile-rdfc steps 1–2 to a secured view with `ecdsa-sd-2023` or baseline `bbs-2023` (#cite("VC-DI-BBS")).
+ Require `verified` true from Verify Derived Proof using `publicKey`, the loader and @sec-profile-rdfc step 3 conversion. Canonicalize statements from the proof-free view. The removed proof supplies data and options. For `ecdsa-sd-2023`, override any contrary suite key selection and verify the base signature under `publicKey` and disclosed N-Quads under the carried proof-scoped P-256 Multikey. In #cite("VC-DI-ECDSA") §3.5.8 `parseDerivedProofValue` step 4 replace 36 with 35 bytes (two-byte header plus compressed point), retaining other checks.
+ Return verified quads as `signedQuads`, `verifiedDocument` as payload, view coverage, any `proof.created` and the suite identifier.

== JOSE and COSE envelopes <sec-profile-jose>

+ Decode by media type per #cite("VC-JOSE-COSE"). Read the algorithm and `kid` from the protected header. Require an absolute verification method IRI for `kid` (UTF-8 for COSE) and assign it to `verificationMethod`. JWT requires three JWS Compact segments and a protected object satisfying #rref("VCQ-DOC-1") and containing exactly `alg`, `kid` and `typ` (`vc+jwt`). Require `COSE_Sign1` for COSE with exactly the protected labels 1 (`alg`), 4 (`kid`) and 16 (`typ` equal to `application/vc+cose`) and an empty unprotected header.
+ Require `keyFor(verificationMethod)` to return a Multikey `publicKey`. Convert it per #rref("VCQ-ISS-6") and require the protected algorithm to match Table 11 for that key type. Take no key from #cite("VC-JOSE-COSE") §4.2’s JsonWebKey provision for controlled identifier documents.
+ Require the envelope signature to verify under the converted key.
+ Require a #rref("VCQ-DOC-1") JSON payload. #cite("VC-JOSE-COSE") §3.1 excludes `vc` and `vp` for JWT. This profile also excludes `nbf`, `aud`, `jti`, `sub` and `cnf` and applies all seven exclusions to COSE. It requires `validUntil` and `exp` to denote the same instant when both occur in either format. Require any `iss` to equal the `issuer` string or, for an object, `issuer.id`.
+ Read any `iat` and `exp` as `created` and `expires` in integer seconds since `1970-01-01T00:00:00Z`. Strip `iss`, `iat` and `exp` before Convert. Return the remaining payload, whole coverage and JOSE algorithm name. The profile authenticates the envelope without testing the current time. Applications can check `iat` and `exp` using local clocks and skew (#cite("RFC7519")).

== Merkle-root cryptosuites <sec-profile-merkle>

#let msec(name, body) = link("../zk-merkle-cryptosuite/#" + name, body)
Each member (#cite("ZK-MERKLE-CRYPTOSUITE") #msec("sec-mrk-members")[Table 2]) fixes plain or salted quad hashes for leaves, tree shape and padding. Each message commits to the member, tree salt, count, root and proof configuration digest. Poseidon2 members also commit to a metadata digest. All members support #msec("sec-mrk-opening")[whole-tree opening]. Only `schnorr-poseidon2-merkle-pos-2026` adds a second tree in index-key order and commits to both roots and the issuer digest (#msec("sec-mrk-index")[MRK-53]), enabling #msec("sec-mrk-partial")[path and range openings].

For a fixed member, tree salt and count, distinct quad sets sharing a message imply a hash collision #cite("ZKSPARQL-SECURITY").

+ Apply @sec-profile-rdfc steps 1–2 with the Merkle suite.
+ Run the suite’s Verify Proof with `publicKey` and the loader. Require `result.verified` true.
+ Return `result.verifiedDocument` as `payload`, `result.signedMessage`, `result.signatureValue`, any `proof.created` instant, whole coverage and the suite identifier.

== Columnar credentials <sec-profile-columns>

In #cite("ZK-COLUMNAR-CREDENTIALS") the signed schema word selects one of six layouts. The #link("../zk-columnar-credentials/#sec-col-message")[message] commits fixed pages of triples grouped by predicate, a dates column and check values for #link("../zk-columnar-credentials/#sec-col-opening")[query-specific page authentication].

+ Require one COL-5 proof map. Set `verificationMethod` to `proof.verificationMethod`. Require a Baby Jubjub `publicKey` from `keyFor(verificationMethod)`.
+ Run COL-22 Verify Proof with that key and the loader. Require `result.verified` true.
+ Return @sec-profile-merkle step 3 outputs plus any `proof.expires` instant.

For `mldsa44-registry-columns-v1`, run #cite("ZKSPARQL-EXACT-PQ-METHOD") Import instead, and for the two `link` suites the import of #link("../zk-columnar-credentials/#req-col-42")[COL-42].

== Reserved IRIs <sec-profile-reserved>

`vcq:VcSdJwt` reserves `application/vc+sd-jwt` JSON-LD claim disclosures (#cite("VC-JOSE-COSE")). `vcq:SdJwtVc` reserves #cite("SD-JWT-VC") JSON without a JSON-LD context, requiring an RDF mapping.

#set heading(numbering: "1.")

= References <sec-refs>

== Normative references <sec-refs-normative>

#references((
  ("BCP47", [Phillips, A.; Davis, M. (eds). #emph[Tags for Identifying Languages]. BCP 47,
    RFC 5646, IETF, September 2009. https://www.rfc-editor.org/rfc/rfc5646.html.]),
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("IEEE754", [IEEE. #emph[IEEE Standard for Floating-Point Arithmetic]. IEEE 754-2019.]),
  ("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1]. W3C
    Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
  ("JSON-LD11-API", [Kellogg, G.; Longley, D.; Champin, P.-A. (eds). #emph[JSON-LD 1.1
    Processing Algorithms and API]. W3C Recommendation, 16 July 2020.
    https://www.w3.org/TR/2020/REC-json-ld11-api-20200716/.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RDF12-N-TRIPLES", [Kellogg, G.; Tomaszuk, D. (eds). #emph[RDF 1.2 N-Triples]. W3C Working
    Draft, 22 November 2026. https://www.w3.org/TR/2026/WD-rdf12-n-triples-20261122/.]),
  ("RDF12-SEMANTICS", [Patel-Schneider, P.; Arndt, D.; Franconi, E. (eds). #emph[RDF 1.2
    Semantics]. W3C Candidate Recommendation Draft, 24 September 2026.
    https://www.w3.org/TR/2026/CRD-rdf12-semantics-20260924/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC7518", [Jones, M. #emph[JSON Web Algorithms (JWA)]. RFC 7518, IETF, May 2015.
    https://www.rfc-editor.org/rfc/rfc7518.]),
  ("RFC8037", [Liusvaara, I. #emph[CFRG Elliptic Curve Diffie-Hellman (ECDH) and Signatures
    in JSON Object Signing and Encryption (JOSE)]. RFC 8037, IETF, January 2017.
    https://www.rfc-editor.org/rfc/rfc8037.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8259", [Bray, T. (ed). #emph[The JavaScript Object Notation (JSON) Data Interchange
    Format]. RFC 8259, IETF, December 2017. https://www.rfc-editor.org/rfc/rfc8259.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
  ("RFC9053", [Schaad, J. #emph[CBOR Object Signing and Encryption (COSE): Initial
    Algorithms]. RFC 9053, IETF, August 2022. https://www.rfc-editor.org/rfc/rfc9053.]),
  ("SHACL", [Knublauch, H.; Kontokostas, D. (eds). #emph[Shapes Constraint Language
    (SHACL)]. W3C Recommendation, 20 July 2017. https://www.w3.org/TR/2017/REC-shacl-20170720/.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("SPARQL12-RESULTS-JSON", [Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Results JSON Format]. W3C Working Draft, 13 August 2026.
    https://www.w3.org/TR/2026/WD-sparql12-results-json-20260813/.]),
  ("VC-BITSTRING-STATUS-LIST", [Sporny, M.; Longley, D.; Prorock, M.; Alkhraishi, M. (eds).
    #emph[Bitstring Status List v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-bitstring-status-list-20250515/.]),
  ("VC-CONFIDENCE-METHOD", [Andrieu, J.; Chen, D. (eds). #emph[Verifiable Credential
    Confidence Methods v1.0]. W3C Working Draft, 4 December 2026.
    https://www.w3.org/TR/2026/WD-vc-confidence-method-20261204/.]),
  ("VC-DATA-INTEGRITY", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Longley, D.; Bernstein, G.
    (eds). #emph[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("VC-DI-BBS", [Bernstein, G.; Sporny, M. (eds). #emph[Data Integrity BBS Cryptosuites
    v1.0]. W3C Candidate Recommendation Draft, 10 September 2026.
    https://www.w3.org/TR/2026/CRD-vc-di-bbs-20260910/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("VC-JOSE-COSE", [Jones, M. B.; Prorock, M.; Cohen, G. (eds). #emph[Securing Verifiable
    Credentials using JOSE and COSE]. W3C Recommendation, 13 October 2026.
    https://www.w3.org/TR/2026/REC-vc-jose-cose-20261013/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. S. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("XPATH-FUNCTIONS-31", [Kay, M. (ed). #emph[XPath and XQuery Functions and Operators 3.1].
    W3C Recommendation, 21 March 2017.
    https://www.w3.org/TR/2017/REC-xpath-functions-31-20170321/.]),
  ("ZKSPARQL-EXACT-PQ-METHOD", [The sparq project. #link("../zksparql-exact-pq-method/")[#emph[Post-Quantum
    Exact Proof Method for SPARQL Query Answers]].]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #link("../zk-columnar-credentials/")[#emph[Columnar
    Credentials for Zero-Knowledge Proofs over RDF]]. Unofficial Proposal Draft, 24 December 2026.
    Published on this site as `zk-columnar-credentials`.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 2026. Published on this site as
    `zk-merkle-cryptosuite`.]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #link("../zk-term-encodings/")[#emph[RDF Term
    Encodings and Primitive Profiles for Zero-Knowledge Proofs]]. Unofficial Proposal Draft,
    24 December 2026. Published on this site as `zk-term-encodings`.]),
))

== Informative references <sec-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("CFRG-BBS", [Looker, T.; Kalos, V.; Whitehead, A.; Lodder, M.; Bernstein, G. M.
    #emph[The BBS Signature Scheme]. IRTF Internet-Draft draft-irtf-cfrg-bbs-signatures,
    work in progress. https://datatracker.ietf.org/doc/draft-irtf-cfrg-bbs-signatures/.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("GROTH16", [Groth, J. #emph[On the Size of Pairing-Based Non-interactive Arguments].
    EUROCRYPT 2016. https://eprint.iacr.org/2016/260.]),
  ("KZG", [Kate, A.; Zaverucha, G. M.; Goldberg, I. #emph[Constant-Size Commitments to
    Polynomials and Their Applications]. ASIACRYPT 2010, LNCS 6477, Springer, 2010.
    https://doi.org/10.1007/978-3-642-17373-8_11.]),
  ("OPENID4VP", [Terbu, O.; Lodderstedt, T.; Yasuda, K.; Fett, D.; Heenan, J.
    #emph[OpenID for Verifiable Presentations 1.0]. OpenID Foundation, 9 July 2025.
    https://openid.net/specs/openid-4-verifiable-presentations-1_0.html.]),
  ("RFC7519", [Jones, M.; Bradley, J.; Sakimura, N. #emph[JSON Web Token (JWT)]. RFC 7519,
    IETF, May 2015. https://www.rfc-editor.org/rfc/rfc7519.]),
  ("RFC9864", [Jones, M. B.; Steele, O. #emph[Fully-Specified Algorithms for JSON Object
    Signing and Encryption (JOSE) and CBOR Object Signing and Encryption (COSE)]. RFC 9864,
    IETF, October 2025. https://www.rfc-editor.org/rfc/rfc9864.]),
  ("SD-JWT-VC", [Terbu, O.; Fett, D.; Campbell, B. #emph[SD-JWT-based Verifiable Digital
    Credentials (SD-JWT VC)]. IETF Internet-Draft draft-ietf-oauth-sd-jwt-vc-28, work in
    progress. https://datatracker.ietf.org/doc/draft-ietf-oauth-sd-jwt-vc/28/.]),
  ("VDL-VOCAB", [W3C Credentials Community Group. #emph[Verifiable Driver's License
    Vocabulary]. Experimental draft, aligned with ISO/IEC 18013-5. https://w3id.org/vdl.
    Context v1: https://github.com/w3c-ccg/vdl-vocab/blob/main/context/v1.jsonld.]),
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project.
    #link("../zk-signature-algorithms/")[#emph[Poseidon2 Signature Algorithms for Verifiable
    Credentials]]. Unofficial Proposal Draft, 24 December 2026. Published on this site as
    `zk-signature-algorithms`.]),
  ("ZKSPARQL-IMPL", [The sparq project.
    #link("../zksparql-implementation-report/")[#emph[Implementation Report for SPARQL Query
    Answers over Verifiable Credentials]]. Non-normative report, 2026. Published on this
    site as `zksparql-implementation-report`.]),
  ("ZKSPARQL-QUERY-PLAN", [The sparq project.
    #link("../zksparql-query-plan/")[#emph[Query Plans for Zero-Knowledge SPARQL Proofs]].
    Unofficial Proposal Draft, 24 December 2026. Published on this site as
    `zksparql-query-plan`.]),
))
