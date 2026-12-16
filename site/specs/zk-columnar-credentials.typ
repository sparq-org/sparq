#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title:"Columnar Credentials for Zero-Knowledge Proofs over RDF")
#set text(size:11pt)
#set par(justify:true)
#set heading(numbering:"1.")
#show heading: heading-anchor
#show table: set par(justify:false)
#set table(align:left)

#let rid(id)=context {
  let tag="["+id+"]"
  if target()=="html" {
    html.elem("span",attrs:(class:"req-id",id:"req-"+lower(id)))[#tag]
  } else {text(size:8pt,weight:"bold",fill:rgb("#555"),tag)}
}

#let cross(doc,id,kind:"req-")=context {
  if target()=="html" {
    let base=if doc=="" {""} else {"../"+lower(doc)+"/"}
    let class=if doc=="" {"req-ref"} else {"main-ref"}
    html.elem("a",attrs:(class:class,href:base+"#"+kind+lower(id)),if kind=="" {raw(id)} else {id})
  } else if kind=="" [#cite(doc) #raw("<"+id+">")] else {id}
}
#let rref=cross.with("")
#let mreq=cross.with("ZKSPARQL-ANSWERS")
#let msec=mreq.with(kind:"")
#let prem=mreq.with(kind:"prem-")
#let enc=cross.with("ZK-TERM-ENCODINGS")
#let esec=enc.with(kind:"")
#let sig=cross.with("ZK-SIGNATURE-ALGORITHMS")
#let ssec=sig.with(kind:"")
#let exact=cross.with("ZKSPARQL-EXACT-METHOD")

#spec-head()

#intro-section("abstract", "Abstract")[
  A #dfn[columnar credential] is an RDF verifiable credential with one
  `schnorr-poseidon2-columns-v2` Data Integrity proof. The issuer signs a
  fixed, salted projection of the graph (§3.3) and issues the credential
  alongside a base credential (§2.1). SPARQL proofs authenticate selected
  pages, dates and check fields against the signature. Section 3.8 adds
  two PROVISIONAL native suites.
]

#sotd()

This research prototype has had no external security audit. It depends on
four drafts — #cite("ZKSPARQL-ANSWERS") (“main”) for profiles, modes and
premises, #cite("ZK-TERM-ENCODINGS") (“ENC”) for keys, Poseidon2 and labels,
#cite("ZK-SIGNATURE-ALGORITHMS") (“SIG”) for signatures and
#cite("ZKSPARQL-EXACT-METHOD") (“EXACT”) for proof methods (§§3.7–3.8)
and commitment bases (§4).
#cite("RDF12-CONCEPTS") is a Candidate Recommendation.

This draft follows engine revision `e0f7e5a8c` (`schnorr-poseidon2-columns-v2`,
`LICENCE2`). Main lists v2 for `vcq:Columns` (#msec("sec-profile-registry")).
EXACT distinguishes this pair from its v1 target. The v1 and v2 identifiers
are never aliases.

#show figure.where(kind:table): set block(breakable:true)
#show table: set text(size:9pt)
#show raw.where(block:true): set block(breakable:false)
#set table(inset:4pt,stroke:0.35pt)
#let tab(cols,title,head,..cells)=figure(
  table(columns:cols,table.header(..head.map(strong)),..cells),
  caption:title)

= Introduction <sec-col-intro>

This section is non-normative except for §§1.1–1.3.
The `vcq:Columns` issuance profile signs RDF with `whole` coverage.
Issuer policy (#msec("sec-issuer-auth")) admits the signing key.

#tab((1fr,4fr),[Where main calls this suite's algorithms],([Role],[Operation]),
  [Issuer],[Create Proof],
  [Holder service],[Verify Proof during Obtain Credential Graph #msec("sec-profile-columns"), then #rref("COL-33")],
  [Proof method],[Column opening (§3.7) in hidden and revealed modes],
  [Verifier],[Revealed — Signature Verification on `signedMessage` and `signatureValue` in Check Revealed Signature Records #msec("sec-alg-records"). Disclosed — Verify Proof via Obtain Credential Graph #mreq("VCQ-MOD-3").])

== Terminology <sec-col-terminology>

#table(columns:(2fr,5fr),
  table.header([*Source*],[*Terms*]),
  [#cite("VC-DATA-MODEL-2.0")],[Verifiable credential, issuer, holder, verifier],
  [#cite("VC-DATA-INTEGRITY")],[Data integrity proof, cryptosuite, proof options, verification method, unsecured and secured data documents],
  [#cite("CID")],[Multikey, multibase],
  [#cite("RDF12-CONCEPTS")],[Triple, quad, IRI, literal, blank node, lexical form, datatype, language tag, triple term, base direction, default graph],
  [#cite("RDF-CANON")],[Canonical N-Quads],
  [#cite("SHACL")],[Shapes graph, data graph, focus node, validation report],
  [#msec("sec-terminology")],[Issuance profile, issuer proof, issuer record, signed message, authorization set and entry, trust requirement, proof method, method proof, witness, holder service, credential graph, credential check],
  [#msec("sec-conversion"), #msec("sec-issuance-model")],[Credential root, context loader],
  [#msec("sec-shapes"), #msec("sec-modes")],[Shape, hidden, revealed and disclosed modes],
  [#msec("sec-trust"), #mreq("VCQ-DAT-3"), #mreq("VCQ-REQ-22")],[Open issuers, issuer graph, `statusPolicy`],
  [SIG],[Baby Jubjub Schnorr, subgroup order `L`, signature bytes, Multikey encoding])

#esec("sec-enc-poseidon") defines the field order `r`, Poseidon2 `P`, the
32-byte big-endian field encoding (here `fieldBytes(x)`) and the halves
`x_hi`, `x_lo` of a 32-byte digest. A salt splits the same way.
A #dfn[column key] is a literal's comparison key under the extended key
profile (#esec("sec-enc-keys"), #enc("ENC-3")).

`||` concatenates bytes. `u8(x)` and `u64(x)` encode unsigned big-endian
integers in one and eight bytes. Define `frame(b)=u64(byteLength(b))||b`.
Positions start at zero.
Prefixes follow #msec("sec-terminology") plus `status:` for
`https://www.w3.org/ns/credentials/status#` and `schema:` for `https://schema.org/`.

== Conformance <sec-col-conformance>

This #cite("VC-DATA-INTEGRITY") §3 specification is normative except for
the abstract, status, diagrams, examples, notes and sections marked non-normative.
PROVISIONAL marks rules subject to revision in later drafts.
Only uppercase MUST and MUST NOT carry BCP 14 force (#cite("RFC2119"), #cite("RFC8174")).
Each bracketed requirement identifier covers all text, steps, formulas
and tables up to the next requirement identifier or heading.
#rref("COL-19") also covers Transformation (§3.2) and Projection (§3.3).

#tab((auto,5fr,4fr),[Product classes],([Class],[Product],[Counterexample (informative)]),
  [D],[Columnar credential, a secured document satisfying §§2.1–2.2],[Includes `challenge` #rref("COL-5")],
  [I],[Issuing processor implementing Create Proof],[Signs 65 triples #rref("COL-8")],
  [V],[Verifying processor implementing Verify Proof and Signature Verification],[Accepts 95 proof bytes #rref("COL-6")],
  [H],[Holder service for columnar credentials],[Pairs different issuers #rref("COL-33")],
  [O],[#dfn[Column opening], a method component authenticating one credential's data against its signed message],[Attributes a birth date to the credential subject from dates alone #rref("COL-36")],
  [M],[Method specification defining such an opening],[Omits the access plan #rref("COL-30")])

Each class in a slash-separated list shares the stated duty.
A product conforms when it meets all requirements for its class in Table 12.

#rid("COL-1") Claims MUST name the class, column schema (§1.3) and, for I/V,
the #rref("COL-20") limits.

== Identifiers <sec-col-registry>

A #dfn[column schema] fixes a query-independent layout (Table 3).
Read its eight ASCII identifier bytes as an unsigned big-endian integer `schema`.
Capacity is the maximum number of triples per credential or rows per page (§2.3).

#rid("COL-2") I/V MUST process `schnorr-poseidon2-columns-v2` proofs using
§§3.1–3.6. The schema identifier fixes the ordered page list and capacities without
a separate page-list hash. I/V/O MUST NOT use an unlisted schema or
change cell encodings (§2.4), pages, digests, message layout or challenge
without a new cryptosuite identifier.

#tab((auto,3fr,2fr,auto,2fr),[Closed schema registry. Page predicates use the prefix `urn:payments:`.],
  ([Identifier],[Credential type],[Date predicate],[Capacity],[Pages 1–4 (capacity)]),
  [`LICENCE2`],[`https://licensing.example/vocab#DrivingLicence`],[`schema:birthDate`],[64],
  [`account` (8), `amount` (8), `returned` (8), `category` (16)])

= Data model <sec-col-data>

== Companion credential <sec-col-companion>

A #dfn[base credential] comes from the same issuer under another profile.
It and the columnar credential are #dfn[companions] if their issuer IRIs
match and their canonical N-Quads are byte-identical (#mreq("VCQ-DAT-5")).
Transformation (§3.2) supplies the columnar graph.

#rid("COL-3") I MUST issue the companion by adding only this suite's
single proof to the base credential's unsecured document.

#rid("COL-33") H MUST recognize companions only when Verify Proof returns
`verified=true` for the columnar credential,
Obtain Credential Graph (#mreq("VCQ-ISS-1")) returns the base graph and
issuer record, the issuer IRIs match and the projected graph digest (§2.9)
equals SHA-256 of the base graph's canonical N-Quads.

#rid("COL-4") D MUST pass Check Shapes with its graph, proof and document
`@context`. I/V MUST run it as prescribed
with the SHACL graph `https://w3id.org/sparq/vcq/columns-shapes`.
`vcqsh:ColumnsCredentialShape` and `vcqsh:ColumnsDateShape` require
one `rdf:type cred:VerifiableCredential` root bearing the schema type, exactly one
`cred:issuer` triple (root to IRI), one or more nonliteral
`cred:credentialSubject` values on the root and no `vcq:verifiedIssuer` predicate.

Check Shapes takes `credentialGraph` and optionally `proof` with the document's
`@context`. It returns nothing or raises the caller's error.

+ With `proof`, add the document's `@context` to the proof map.
  Run Convert Payload steps 2–3 (#msec("sec-conversion")) on it.
  Require exactly one node typed `sec:DataIntegrityProof` in the resulting
  graph. Rename its blank nodes apart from those in `credentialGraph`
  and merge the graphs.
+ Validate without inference (#cite("SHACL") §§3.4, 3.6).
  Require completion without failure and `sh:conforms` true.
  Without `proof`, any `sec:DataIntegrityProof` node in `credentialGraph`
  fails the closed `vcqsh:ColumnsProofShape`.

== Proof representation <sec-col-proof>

#rid("COL-5") The single issuer proof MUST be a JSON map containing exactly
`type=DataIntegrityProof`, `cryptosuite=schnorr-poseidon2-columns-v2`,
an absolute IRI `verificationMethod`, `proofPurpose=assertionMethod`,
`proofValue` and optional `created` and `expires` (#cite("VC-DATA-INTEGRITY") §2.1).
Each supplied time MUST lie in the lexical space of `xsd:dateTimeStamp` (#cite("XMLSCHEMA11-2"))
and yield column key class `0x03` as an `xsd:dateTime` (#enc("ENC-3")).
Read the first eight payload bytes as an unsigned big-endian integer.
Subtract `2^63` to obtain signed milliseconds since `1970-01-01T00:00:00Z`.

#rid("COL-6") `proofValue` MUST encode 96 bytes in base58-btc multibase
(#cite("CID") §2.4), with 64 #sig("SIG-2") signature bytes `compressed(R)||s`
followed by 32 bytes of issuance salt. V MUST refuse every other length.

#rid("COL-7") I/V/O MUST accept only Multikey methods whose `publicKeyMultibase`
encodes a prime-order Baby Jubjub key passing #sig("SIG-6")
(#ssec("sec-sig-keys")).

== Column schema <sec-col-schema>

A #dfn[page] has fixed capacity (§2.5). Page 0 holds all `n` distinct
canonical quads at schema capacity. Page `i≥1` holds every triple with
predicate `i` from Table 3 in page-0 order.

#rid("COL-8") D MUST match exactly one Table 3 schema by root type and
keep `n` and each listed predicate's triple count within their respective
page capacities. I MUST refuse violations.

== Cells <sec-col-cells>

A #dfn[cell] encodes a term in three field elements. Its identity
determines joins and term equality. A reversible identity determines the
term. The family `F` governs comparisons and arithmetic on the value `V`.

#rid("COL-9") I/V MUST apply Table 4 to every term. O MUST apply it to
each request term it encodes. Reject triple terms and literals with base
direction (#enc("ENC-2")). Use the first match, ASCII digits and signs,
and `r−abs(V)` for negative `V`. Use the reversible identity if available.
Otherwise use `2^248+16h`, where `h` is the first 30 bytes of
`SHA-256("EXACTTM1"||frame(t))` as an unsigned big-endian integer.
Write `t` in canonical N-Quads syntax.

Lengths count UTF-8 bytes. For a string `s` of at most 12 bytes,
`pack(s)=Σ(i=0..11) c_i·512^(11−i)`. Each `c_i` equals byte `i` plus one
or zero beyond the end of `s`.
`datecode` reads `YYYY-MM-DD` as decimal `YYYYMMDD` for any predicate.
For a number `v`, `B` means `abs(v)·10^18<2^109`.

#tab((1fr,4fr,2fr,2.6fr),[Cells. Unprefixed datatypes use `xsd:`. A dash denotes a hashed identity.],
  ([F],[Term],[V],[Reversible identity]),
  [1],[IRI],[0],[≤30 bytes — `2^241` plus unsigned big-endian UTF-8 right-padded to 30 bytes with zeros],
  [2],[Canonically labelled blank node],[0],[—],
  [3],[`integer`, optional sign then digits, B],[`v·10^18`],[`2^110+V` for the canonical form only],
  [4],[`decimal`, optional sign, point with digits on either or both sides, ≤18 written fractional digits including trailing zeros, B],[`v·10^18`],[`3·2^110+V` for the canonical form only],
  [10],[`decimal`, optional sign then digits, B],[`v·10^18`],[`5·2^110+V` for the canonical form only],
  [5],[`date` exactly `YYYY-MM-DD`, nonzero year, key class `0x08`],[`datecode`],[—],
  [6],[`boolean` `true,1,false,0`],[1,1,0,0],[—],
  [7],[`string` ≤12 bytes],[`pack(lexical form)`],[`2^120+V`],
  [8],[Other `string`],[1],[—],
  [12, 13],[`dateTime` `YYYY-MM-DDThh:mm:ss`, nonzero year, hour ≤23. Family 12 adds `Z` or `±hh:mm` through `14:00` (key class `0x03`). Family 13 has no suffix (key class `0x04`).],[First eight column key payload bytes, unsigned big-endian],[`2^121+c`],
  [14],[`dayTimeDuration` `PT0S` or a prefix (`PT` or `-PT`) followed by `hH`, `mM` or both in order, `1≤h≤14`, `1≤m≤59` without leading zeros],[Signed minutes],[`2^122+V`],
  [`15+pack(l)`],[Lowercased language tag `l` and lexical form each ≤12 bytes],[`pack(lexical form)`],[`2^120+V+F·2^125`],
  [11],[Other language-tagged literal except an empty lexical form with a tag >12 bytes],[0],[—],
  [9],[Remaining literal],[0],[—])

Canonical forms in families 3 and 10 use `-` only for negative numbers
and omit leading zeros. Family 4 appends a point and a fraction without
trailing zeros, using `.0` for integers. For families 12 and 13, use
`c=year+2^14·month+2^18·day+2^23·hour+2^28·minute+2^34·second+2^40·z+2^42·oh+2^46·om`.
Set `z` to 0, 1, 2 or 3 for no suffix, `Z`, `+` or `-`, respectively.
Offset hours `oh` and minutes `om` are zero for no suffix or `Z`.

#rid("COL-39") For any family 9 literal in the graph with a datatype IRI
starting with `http://www.w3.org/2001/XMLSchema#` (XSD), I MUST refuse
issuance and V/H MUST refuse import. Verify Proof returns failure.
Other family 9 literals are admitted subject to #rref("COL-40").

#note[Comparisons never depend on XSD literals that Table 4 cannot interpret,
including fractional-second `xsd:dateTime` values. Admitted terms retain
their v1 encodings.]

#rid("COL-40") I/V/H MUST enforce these `LICENCE2` limits at issuance and import.

#table(columns:(auto,1fr),
  table.header([*Triples*],[*Limits*]),
  [All],[`F∈{3,4,10} ⇒ abs(v)·10^18<2^96`],
  [`schema:name`],[Family 7 objects (plain strings ≤12 bytes)],
  [Pages 1–4],[IRI terms ≤30 bytes, object families outside `{8,9,11,14}` (strings and tags ≤12 bytes each)],
  [Pages 2–4],[No blank subjects or objects (page 1 permits both)])

== Pages <sec-col-pages>

#rid("COL-10") I/V MUST encode each triple `(s,p,o)` as the #dfn[row]
`(id(s),F(s),id(p),id(o),F(o),V(o))`, where `id` denotes identity.
Use canonical N-Quads line order and pad with all-zero rows to capacity.

#rid("COL-11") Page `i` with `k` triples and capacity `c` MUST have root
`P(EXACTTB2,i,k,row_0,…,row_(c−1))` with rows flattened in order.

== Date column <sec-col-date>

#rid("COL-12") Date predicate objects MUST have family 5.
The #dfn[date column] holds `c` codes at page-0 capacity `c`.
Set `code_j` to the object's `datecode` for each date predicate row `j<n`
and to zero elsewhere, including beyond capacity.
Pack seven codes per word, `w_i=Σ(k=0..6) code_(7i+k)·2^(32(6−k))`.
The date digest is `P(EXACTBD1,w_0,…,w_(ceil(c/7)−1))` (ten words).

== What the columns bind <sec-col-binding>

The signature asserts that the signed values match Projection (§3.3).
The date column includes dates for every subject, including nodes other
than the credential subject. A nonzero code binds the date, position
and predicate without identifying the subject #cite("ZKSPARQL-SECURITY").

#rid("COL-36") O MUST read page 0 with the date column unless all three
conditions hold.

+ The codes alone determine each credential's answer.
+ Exactly one triple pattern uses the date predicate.
+ Its subject is a variable absent from every other pattern and from
  all expressions and projections.

For a named, constrained or joined subject (including a `cred:credentialSubject`
object), O MUST evaluate page 0 using family 5 values or the method MUST
refuse the query. M MUST justify why each plan's pages and fields suffice
(#mreq("VCQ-DAT-4")).

== Check fields <sec-col-checks>

#rid("COL-13") I/V MUST derive the #dfn[check fields] (four time codes,
holder key and status entries) from the graph and proof options
(#msec("sec-credential-checks")). Any failed condition aborts Projection.

+ The root permits at most one `cred:validFrom` and one `cred:validUntil`.
  Require family 12 (zoned, whole seconds) and the lexical pattern of
  `vcqsh:ColumnsCredentialShape` for both.
  Read validity values and proof times in milliseconds per #rref("COL-5").
  Each instant `t` has #dfn[time code] `t+2^63+1`. Zero denotes absence.
  Decode nonzero codes by subtracting `2^63+1`.
+ Extract the holder key `(h_x,h_y)` exactly when the root has exactly one
  `cred:credentialSubject` and that node has exactly one `cred:confidenceMethod`
  typed `sec:Multikey` with exactly one `sec:publicKeyMultibase`,
  a `sec:multibase` literal canonically encoding a Baby Jubjub key
  passing #sig("SIG-6") (#ssec("sec-sig-keys")). Otherwise encode `(0,0)`
  for a bearer credential.
+ Require at most four root `cred:credentialStatus` values, each matching
  `vcqsh:ColumnsStatusEntryShape`. For an explicit `status:statusSize`,
  require one of the two `http:` spellings in Table 5. #rref("COL-39") applies first.
  In canonical triple order encode each #dfn[status entry] as
  `(u_hi,u_lo,purpose,index)`. Set `u=SHA-256("EXACTUR1"||url)` for
  the UTF-8 `status:statusListCredential` IRI `url` (HTTP or HTTPS,
  nonempty host without `@`). Encode `revocation` as 1, `suspension`
  as 2 and the index as an unsigned integer below `2^32`.

#tab((5fr,1.6fr,1.5fr),[The entries omit `status:statusSize`. The #cite("VC-DATA-MODEL-2.0") context emits the last spelling for explicit sizes.],
  ([`status:statusSize`],[Issuance],[#mreq("VCQ-CHK-4")]),
  [Absent],[Accepted],[Accepted],
  [`"1"^^<http://www.w3.org/2001/XMLSchema#integer>`],[Accepted],[Accepted],
  [`"1"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger>`],[Refused #rref("COL-39")],[Refused],
  [`"1"^^<https://www.w3.org/2001/XMLSchema#integer>`],[Refused #rref("COL-13")],[Accepted])

#rid("COL-14") For `k` entries the status digest MUST equal
`P(EXACTSE1,k,e_0,…,e_3)`. Each `e_i` supplies entry `i`'s four elements
or four zeros for an unused slot.

#rid("COL-37") For #mreq("VCQ-CHK-4"), O MUST recompute the #rref("COL-14")
digest from read entries, read page 0 and require every `status:statusSize`
object's identity to equal `2^110+10^18` (`"1"^^xsd:integer`).
The method MUST refuse requests with `statusPolicy` unless O does all three.

== Digests and signed message <sec-col-message>

#rid("COL-15") I/V MUST compute the following SHA-256 digests (#cite("FIPS180-4")).
Use UTF-8 for `suite` (cryptosuite identifier), `config` (`assertionMethod/checked-envelope`),
`credentialType` (the Table 3 type IRI), `issuer` (issuer IRI) and `vm` (`verificationMethod`).
Use canonical N-Quads `doc` (§3.2) and its term syntax for the credential
root `root` and each `term`.

For `residual`, skip date predicate lines in `doc`. Retain each remaining
line's position `j` and order. Strip the final space, full stop and line
feed to obtain `line_j`. For `header`, include all distinct subjects,
predicates and objects once in increasing byte order.

```
type=SHA-256("EXACTTY1"||u64(schema)||frame(credentialType))
identity=SHA-256("EXACTID1"||frame(issuer)||frame(vm))
graph=SHA-256(doc)
residual=SHA-256("EXACTRS1"||u8(j)||frame(line_j)||…)
header=SHA-256("EXACTHD1"||frame(suite)||type||frame(config)
               ||frame(root)||graph||residual||frame(term)||…)
```

#rid("COL-16") The signed message MUST be the field element `m` computed
from these 28 arguments.
`A_x,A_y` are the issuer key coordinates. The #dfn[message bytes] are `fieldBytes(m)`.

```
m=P(EXACTMS4,schema,type_hi,type_lo,identity_hi,identity_lo,
    A_x,A_y,salt_hi,salt_lo,header_hi,header_lo,n,date digest,
    graph_hi,graph_lo,t_validFrom,t_validUntil,t_created,t_expires,
    h_x,h_y,status digest,root_0,root_1,root_2,root_3,root_4)
```

#rid("COL-17") Signing and verification MUST follow #sig("SIG-1") on `m`
with challenge `P(EXACTSC1,R_x,R_y,A_x,A_y,m) mod L`.
#sig("SIG-1") permits fresh draws. A signer deriving the nonce MUST set
`k'=P(EXACTSN1,a,m)` and `k=k' mod L`. On zero, retry with `P(EXACTSN1,k',m) mod L`.

#rid("COL-18") I MUST draw a fresh, single-use salt uniformly from all
32-byte strings with a cryptographically secure generator. // privacy-claims-allow: a requirement on the random source, not a privacy or soundness claim

= Algorithms <sec-col-algorithms>

Native suites (§3.8) share §§2.3–2.8, Projection and column opening.
Only Schnorr uses the proof map (#rref("COL-5")), Multikey issuer key
(#rref("COL-7")) and 96-byte `proofValue` (#rref("COL-6")).

#rid("COL-19") I/V MUST return the prescribed result or error for the
inputs, loader and #rref("COL-20") limits. The #dfn[instance loader]
uses fixed local contexts without retrieval. For `vcq:Columns`, apply
#msec("sec-issuance-model"), including each digest check.
On unmet conditions or exceeded limits, terminate with the named error
(#cite("VC-DATA-INTEGRITY") §4.7). Propagate callee errors unless otherwise specified.

== Instantiate Cryptosuite <sec-col-instantiate>

#rid("COL-34") I/V MUST instantiate a #cite("VC-DATA-INTEGRITY") §3
structure from the map `options`.

+ Start with an empty `cryptosuite`. Return it unless `options.type=DataIntegrityProof`
  and `options.cryptosuite` names this suite.
+ Set `createProof(inputDocument,proofOptions)` to raise
  `PROOF_GENERATION_ERROR` if `inputDocument` contains `proof`, otherwise
  call Create Proof on those inputs. Set `verifyProof` to Verify Proof.
  Replace unsupported operations with algorithms raising
  `PROOF_GENERATION_ERROR` for creation or `PROOF_VERIFICATION_ERROR`
  for verification.
+ Return the structure.

== Transformation <sec-col-transformation>

Transformation takes `unsecuredDocument` (a map without `proof`) and
proof options `options`. Failure raises `PROOF_TRANSFORMATION_ERROR`.

+ Require `options.type=DataIntegrityProof` and this suite's identifier in `options.cryptosuite`.
+ Run Convert Payload steps 1–6 (#msec("sec-conversion")) on
  `unsecuredDocument` with `whole` coverage and the instance loader to
  obtain `credentialGraph`.
+ Require #enc("ENC-2") for each quad.
+ Canonicalize `credentialGraph` using RDFC-1.0 with SHA-256
  (#cite("RDF-CANON") Appendix A). Limit the canonical N-Quads `doc` to 65,536 bytes.
+ Return `doc,credentialGraph`.

#rid("COL-20") I/V MUST set and declare limits on context count and total
size, document member and element counts, and Hash N-Degree Quads calls
and attempted permutations.

== Projection <sec-col-projection>

Projection takes `doc,credentialGraph,options` and uses the caller's error.

+ Require only default-graph quads in `doc`. Determine the schema and `n`
  from `credentialGraph` and `doc`. Require #rref("COL-8").
+ Compute cells (#rref("COL-9")), then enforce #rref("COL-39") and
  #rref("COL-40"). Compute rows, page roots, the date column and digest,
  check fields using `options` and the status digest (#rref("COL-10")–#rref("COL-14")).
+ Return the #rref("COL-15") digests, `n` and step 2 outputs except standalone cells.

== Create Proof <sec-col-create>

#rid("COL-21") I MUST create a proof from `unsecuredDocument` and `options`.
Propagate `PROOF_TRANSFORMATION_ERROR` from Transformation. Every other
failure raises `PROOF_GENERATION_ERROR`.

+ Require `options` to satisfy #rref("COL-5") with `proofValue` omitted.
+ Obtain `keyPair` for `options.verificationMethod`. Require a private key
  and a public key satisfying #rref("COL-7").
+ Run Transformation on `unsecuredDocument,options`, obtaining `doc,credentialGraph`.
  Run Check Shapes on `credentialGraph`.
+ Run Projection on `doc,credentialGraph,options`.
+ Require a fresh `salt` from the generator (#rref("COL-18")).
+ Compute `m` (#rref("COL-16")) and sign it (#rref("COL-17")).
+ Copy `options` to `proof` and add `proofValue` (#rref("COL-6")).
  Run Check Shapes on `credentialGraph,proof` and `unsecuredDocument`'s `@context`.
+ Return `proof`.

== Verify Proof <sec-col-verify>

#rid("COL-22") V MUST verify `securedDocument` with an optional `publicKey`.
The results in order are a boolean `verified`, a map `verifiedDocument` and
two byte strings `signedMessage` and `signatureValue`. The last three allow null.

+ Require a single map `securedDocument.proof` as `proof`, otherwise raise
  `PROOF_VERIFICATION_ERROR`.
+ Copy the document without `proof` to `unsecuredDocument` and `proof`
  without `proofValue` to `proofOptions`.
+ In steps 4–11, propagate `PROOF_TRANSFORMATION_ERROR` and return
  `(false,null,null,null)` on every other failure, including other callee errors.
+ Require `proof` to satisfy #rref("COL-5"). Decode `proof.proofValue` into
  `signature` and `salt` per #rref("COL-6").
+ If `publicKey` is omitted, run Retrieve Verification Method (#cite("CID") §3.3)
  for `proofOptions.verificationMethod` with the `assertionMethod` relationship.
  Require a Multikey. Decode `publicKeyMultibase` into `publicKey`
  (#ssec("sec-sig-keys")).
+ Require `publicKey` to satisfy #rref("COL-7").
+ Run Transformation on `unsecuredDocument,proofOptions`, obtaining `doc,credentialGraph`.
+ Run Check Shapes on `credentialGraph,proof` and `unsecuredDocument`'s `@context`.
+ Run Projection on `doc,credentialGraph,proofOptions`.
+ Compute the message bytes `message` from the projection, `salt` and
  `publicKey` (#rref("COL-16")). Require Signature Verification on
  `message,signature,publicKey` to return true.
+ Return `(true,unsecuredDocument,message,signature)`.

#rid("COL-23") V MUST finish steps 4–6 before step 7.

== Signature Verification <sec-col-verification>

Signature Verification takes byte strings `message` and `signature` and a public key.

#rid("COL-24") V MUST return true exactly when `message=fieldBytes(m)` for
`0≤m<r`, `signature` decodes under #sig("SIG-2") in 64 bytes, the key
passes #rref("COL-7") and #rref("COL-17") accepts the signature on `m`.
Return false on any failure.

== Column opening <sec-col-opening>

In a method proof, “require” excludes witnesses violating the condition.
O hashes every row of a #dfn[read page] and accepts an #dfn[opaque input]
without checking its derivation. Recomputed roots and digests authenticate
rows, codes and entries.

#rid("COL-35") O MUST fill each `m` position from Table 6.
The method proof MUST otherwise use only authenticated outputs.
These are the rows, codes and entries read, `n`, time codes, holder key,
graph digest, authorization entry or issuer record and, in revealed mode, `m`.

#tab((2fr,3fr),[Opening inputs including both halves of split values],
  ([Input],[Source]),
  [`schema`, type digest],[Constants for the schema admitted by the request],
  [Identity digest, `A_x,A_y`],[#rref("COL-25") authorization entry or issuer record],
  [Issuance salt, header digest],[Opaque],
  [Graph digest],[Opaque, compared under #rref("COL-31")],
  [`n`],[Private, bounded by #rref("COL-25"), live count if reading page 0],
  [Date digest],[#rref("COL-27") if read, otherwise opaque],
  [Four time codes, `h_x,h_y`],[Private, read for requested checks],
  [Status digest],[#rref("COL-37") if checked, otherwise opaque],
  [Each page root],[#rref("COL-26") if read, otherwise opaque])

#rid("COL-25") For each selected credential O MUST require
`1≤n≤schema capacity` and recompute `m` (#rref("COL-16"), #rref("COL-35")).
Bind the issuer key and #rref("COL-15") identity digest to one source.
For a trust list or listed keys, use an authorization entry covering
`vcq:Columns` (#mreq("VCQ-AUT-1"), #mreq("VCQ-AUT-3")). For open issuers
use the credential's proof-bound issuer record (#mreq("VCQ-AUT-4")).
Use the same issuer IRI for the issuer graph and #rref("COL-31").
In hidden mode O MUST verify the signature on `m` under that key (#rref("COL-17")).
In revealed Schnorr mode O MUST require the message bytes to equal
`signedMessage` in the record whose `credentialIndex` matches the credential's
index and bind that record's verification method to the same source
(#mreq("VCQ-MOD-2")).

#rid("COL-26") O MUST take each read page at full capacity.
Require `k` live rows (nonzero subject identity) followed by all-zero rows.
Recompute the #rref("COL-11") root and require `k=n` on page 0.

#rid("COL-27") When O reads the date column, it MUST take one code per
position up to the page-0 capacity, including padding.
Require each nonzero code to precede position
`n` and represent a valid proleptic Gregorian `YYYYMMDD` with year 1–9999.
Recompute the #rref("COL-12") digest.

#rid("COL-28") O combining rows across credentials MUST hash signed rows
before adding `j+1` to every blank-node identity in credential slot `j`
(#enc("ENC-8")). O MUST NOT admit more than 15 slots.

#rid("COL-29") O MUST use identities after the #rref("COL-28") slot
addition for term equality (#enc("ENC-8")) and read values only as Table 7 permits.
O MUST decide a #mreq("VCQ-ANS-7") value comparison by identity alone
only when term and value equality coincide for the operands.
If neither values nor identities suffice, the method MUST refuse the
comparison and M MUST list the exclusion (#mreq("VCQ-ANS-6")).
Compare and add families 3, 4 and 10 as signed integers `v·10^18`.
Computed results satisfy `B`. A comparison can test `x<y` as
`x−y+2^110<2^110` on unsigned field representatives.

#tab((1.5fr,2.3fr,2.8fr),[Permitted operations],([Operation],[Value families],[Identity alone]),
  [Term equality, joins, `DISTINCT`],[None],[Always],
  [`=`, `!=`],[Within `{3,4,10}`, `{5}`, `{6}`, `{7}`, `{12,13}` or one packed language family. At Create step 8, #exact("EXACT-39") treats comparisons between families 12 and 13 as query exclusions.],[IRIs, blank nodes, different term kinds, pairs of `xsd:string` or language-tagged literals. For unrecognized datatypes, identical terms compare equal and other comparisons yield an error.],
  [`<,>,<=,>=`],[As for `=`],[Never],
  [Exact `ORDER BY`],[`(3,4,10)<6<(12,13)<5<7`, then packed language families. At equal keys a family 13 value precedes a family 12 value.],[Projected identities break slice ties.],
  [Arithmetic],[3, 4 and 10],[Never],
  [Effective Boolean value],[3, 4, 6, 7 and 10. Family 8 is always true.],[Never])

#note[The engine treats mixed 12/13 comparisons as indeterminate when
`abs(V_1−V_2)≤50,400,000` milliseconds and compares keys otherwise.]

Family 9 supports only identity, even for recognized request datatypes
such as `xsd:double` and `xsd:int`. Family 14 uses its value only for
reversibility. #mreq("VCQ-ANS-7") treats `xsd:dayTimeDuration` as unrecognized.

#rid("COL-30") In hidden mode O MUST NOT disclose `m`, its inputs, the
signature, rows, cells, date codes, check fields or derivatives beyond
what the request, result and acceptance imply (#mreq("VCQ-MOD-1")).
For revealed Schnorr signatures O MUST expose only `m` in the
#mreq("VCQ-PRE-5") record. For each admitted query M MUST specify an
access plan (pages, date column and check fields read) determined by the request alone.

#rid("COL-31") O combining credentials MUST exclude pairs matching in
both issuer IRI and graph digest.

#dfn[CA1] assumes that the issuer derived every projected value by applying
Projection (§3.3) to the graph it signs.

#rid("COL-38") M MUST specify the issuer IRI equality test for
#rref("COL-31") and make S1 (#msec("sec-statement")) conditional on CA1
where it relies on graph digest comparison (#mreq("VCQ-DAT-5")).

#rid("COL-41") For either EXACT method with holder binding,
H MUST sign and O MUST verify
the #exact("EXACT-26") holder message once per distinct in-scope Baby
Jubjub holder key. Use the holder domains there, never the issuer domains
of #rref("COL-17").

== PROVISIONAL revealed signature suites <sec-col-link>

A #dfn[native credential] consists of canonical default-graph N-Quads,
a verification method IRI, a typed public key `rawKey`, a secret 32-byte
salt (#rref("COL-18")), optional proof instants and a signature under
one of these suites.

#rid("COL-42") I MUST issue and V/H MUST import native credentials only
in this form. Before import V/H MUST check canonical N-Quads, repeat
Projection and verify the signature.

#table(columns:(auto,1fr,auto),
  table.header([*Suite*],[*Verification*],[*Public key/signature bytes*]),
  [`ed25519-columns-link-v2`],[Strict Ed25519 (#enc("ENC-13")) with #enc("ENC-12") keys],[32/64],
  [`mldsa44-columns-link-v2`],[Pure ML-DSA-44, `ML-DSA.Verify` with an empty context string #cite("FIPS204")],[1312/2420])

#rid("COL-43") The typed key selects the suite. I/V/O MUST use its
identifier as `suite` in #rref("COL-15") and below.

+ Replace `EXACTHD1` with `LINKHDR1` in the header and `EXACTMS4` with
  `LINKMSG1` in #rref("COL-16").
+ Replace `A_x,A_y` in the message and authorization row (#exact("EXACT-41"))
  with the halves of `SHA-256("LINKKEY1"||frame(suite)||frame(rawKey))`.
+ I MUST sign and V MUST verify `SHA-256(suite)||fieldBytes(m)`.

#rid("COL-44") H/V MUST accept a request for a native suite only under
all three conditions. H/V MUST NOT fall back to the hidden method.

+ The request names `urn:sparq:vcq:method:exact-g16-linkable:v1` and mode `revealed`.
+ It pins one issuer, one verification method IRI and one valid
  `vcq:NativeIssuerKey` for that suite. The key uses
  `publicKeyMultibase="u"||base64url(rawKey)` without padding.
+ It omits trust lists and sets the #exact("EXACT-3") parameters to
  satisfy `1≤minCredentials=maxCredentials≤4`.

#rid("COL-45") H MUST refuse a native-suite presentation unless the user
explicitly consents to that request.

#rid("COL-46") H MUST encode the presentation's `proofValue` in the
#rref("COL-44") multibase. The 128-byte Groth16 proof precedes exactly one
`fieldBytes(m)||signature` pair per slot. Every slot is live.
The pairs replace the #mreq("VCQ-PRE-5") records. Order slots by strictly
increasing `m`, including for agreed commitments (#exact("EXACT-28")).
Before Groth16 verification V MUST check the total length, each field
encoding, the order and each signature under the pinned key.

#rid("COL-47") O/V MUST bind the ordered pairs to the statement.
Let `pairs` be their concatenation.

+ Compute the #exact("EXACT-40") context digest `Ctx` with the selected
  method, suite, profile and `revealed` mode. Replace it with
  `SHA-256("LINKCTX1"||fieldBytes(Ctx_hi)||fieldBytes(Ctx_lo)||frame(pairs))`.
+ In the #exact("EXACT-42") public input, use the new digest halves,
  replace `EXACTST2` with `LINKSTM1` and insert each recomputed `m` in
  order before the release words.

= Domain labels <sec-col-labels>

#rid("COL-32") I/V/O MUST use the labels and encodings in #esec("tab-domains")
(#enc("ENC-11")). #exact("EXACT-28") defines the commitment bases and
dataset digest. The digest takes `EXACTMS4` for Schnorr or `LINKMSG1`
for §3.8 as its second argument.

= Security considerations <sec-col-security>

This section is non-normative.

Verification authenticates the recomputed message under the stated
assumptions. Issuer policy determines signer acceptability.
All Schnorr premises and inferences are assumed (#mreq("VCQ-MTH-6")).
#cite("ZKSPARQL-SECURITY") defines CA2–CA7 and analyses CA1.
#msec("sec-premises") defines shared premises.
Only the ML-DSA-44 issuer signature is post-quantum. Groth16 soundness,
commitments and holder binding remain classical.

#tab((1.7fr,1.7fr,1.6fr,3fr),[Classical (C) and quantum (Q) Schnorr verdicts (#msec("sec-adversaries")). \+ denotes conditional success and − failure. Q successes assume CA5 and quantum bounds.],
  ([Property],[C],[Q],[Consequence]),
  [New message authenticity],[\+ CA6 (#prem("DL-BJJ"), #prem("RF-P2"))],[− #cite("SHOR")],[Only the classical model excludes forgery of new messages.],
  [Fixed message binding],[\+ #prem("CR-P2"), #prem("CR-SHA256")],[\+ Same],[`m` binds inputs, digest preimages, rows and dates.],
  [Term identity and scoping],[\+ Reversible, CA2 for hashes],[\+ Same],[Equal identities imply equal terms within a credential and after scoping across credentials.],
  [Opening soundness],[\+ #prem("KS"), authenticity, binding, #rref("COL-25")],[− Authenticity fails],[A classical opening ties outputs to a message signed by an admitted key.],
  [Graph agreement],[\+ Opening soundness, CA1],[− Authenticity fails],[S1 duplicate detection depends on correct projection.],
  [Date completeness],[\+ CA7],[\+ CA7],[Issued dates pass the calendar check.],
  [Input separation],[\+ CA3, CR-P2],[\+ Same],[CA3 separates inputs and #prem("CR-P2") separates outputs.],
  [Key validity],[\+ #rref("COL-7")],[\+ #rref("COL-7")],[Acceptance always requires a valid Baby Jubjub key.],
  [Graph hiding given `m` alone],[\+ CA4, #prem("RF-P2")],[\+ Same, salt search ≈`2^128`],[Secret salt hides graphs while exposing message equality.],
  [Graph hiding given unsalted data],[− Recomputation],[− Same],[Digests and roots confirm guesses, and some cells reveal terms.],
  [Hidden input privacy],[\+ Method #prem("ZK"), #rref("COL-30")],[\+ Perfect or statistical ZK],[Stored proofs need perfect or statistical zero knowledge against quantum adversaries.])

Sharing Schnorr keys across suites such as #cite("ZK-MERKLE-CRYPTOSUITE")
relies on domain separation and collision resistance #cite("ZKSPARQL-SECURITY").
Canonicalization needs separate #rref("COL-20") limits even with fixed
capacities #cite("ZKSPARQL-SECURITY").

= Privacy considerations <sec-col-privacy>

This section is non-normative.

Openings hide page lengths and `n`. Hidden mode reveals only results
and public method data. Revealed records keep salts private
(#mreq("VCQ-PRE-7")). Disclosed credentials expose the projection
#cite("ZKSPARQL-SECURITY").

#tab((2fr,1.4fr,2fr,1.8fr),[Schnorr observations classified under #mreq("VCQ-MTH-11").],
  ([Observation],[Mode],[Carrier or source],[Classification]),
  [Suite, schema, capacities, page list, type digest],[All],[Request profile],[Request-determined, single schema],
  [Credential count],[All],[Method proof or record count],[Recurring unless fixed by request],
  [`credentialIndex`],[Revealed],[Record],[Function of count],
  [`m`],[Revealed],[`signedMessage`],[Recurring per credential],
  [Issuer signature],[Revealed],[`signatureValue`],[Recurring],
  [Verification method IRI],[Revealed],[`verificationMethod`],[Recurring unless one authorization entry],
  [Issuer IRI, key, controller],[Revealed, open issuers #mreq("VCQ-PRE-6")],[`issuer` and `verificationMethod` object],[Recurring],
  [Identity digest],[Revealed],[Issuer and verification method IRIs],[Function of both],
  [Graph, salt, signature, checks],[Disclosed],[Credential and `proofValue`],[Recurring],
  [`m`, digests, roots, rows, codes, `n`],[Disclosed],[Projection],[Recurring],
  [Holder's entry and mode selections],[All],[Presentation],[Recurring])

In §3.8 the only extra disclosures are `m` and the issuer signature,
both stable per credential. Any verifier, issuer or observer can link
presentations of that credential. The salt stays private.
Revealed and disclosed modes are linkable. Hidden unlinkability requires
request-determined or fresh observations apart from the result
(#mreq("VCQ-MOD-1"), #mreq("VCQ-MTH-11")) #cite("ZKSPARQL-SECURITY").

#set heading(numbering:none)
#show raw.where(block:true): it=>{
  let key=regex("[0-9a-f]{137}")
  if target()=="html" or not it.text.contains(key) {it} else {
    raw(it.text.replace(key,m=>m.text.slice(0,73)+"\n"+m.text.slice(73)),block:true)
  }
}
= Appendix A. Test vectors <sec-col-vectors>

This section is non-normative.

The Schnorr vectors were computed at sparq `e0f7e5a8c9914cde558c02554956f85308682d04`
using `sparq-merkle-suite` operations
`columns::issue_with_times`, `columns::open`, `Opening::message`,
`table::encode` and `sparq-zk`'s `sig::columns::verify`. Identities,
digests, roots and `m` use 32-byte big-endian hex. Families, `n`, instants
and time codes use decimal.

#rref("COL-18") and #sig("SIG-1") exclude these test keys, salts and nonces
from issuance. The key pair for `urn:key:1` comes from `keypair_from_seed`
with 32 bytes of `0x01`. The issuer scalar `a` (32 bytes little-endian)
precedes the Multikey. The signer derives `k` by #rref("COL-17").

```
20ded7bb9f76468b0a6ea615f7d7065d9258606beb4885843ba988ac373b0f00
f8180c0011932c73aa883c1bb2df0890c2e5eaf9f4ba79582867ed1bd906d863b87b5fe7821a0ff4c5132dc1cf212fb066ed462850c724ecf6726149b97a7a1cb5433ebb9
```

== A.1 Cells <sec-col-vec-cells>

#tab((2fr,1fr,5fr),[Term encodings before credential admission under #rref("COL-39")],
  ([Term],[Family],[Identity (hex) \ Value (decimal)]),
  [`<urn:driver>`],[1],[`000275726e3a6472697665720000000000000000000000000000000000000000` \ 0],
  [`_:c14n0`],[2],[`010d33352e83f260bb9fcb50acc0aebb914c1cc81e4f3ca62a843af08cd91c60` \ 0],
  [`"18"^^xsd:integer`],[3],[`000000000000000000000000000000000000400000000000f9ccd8a1c5080000` \ 18000000000000000000],
  [`"018"^^xsd:integer`],[3],[`010a9b782f2a7f67f1290bc4e2451b773b6c781cb033ae066f478c8d4aac63b0` \ 18000000000000000000],
  [`"1310.5"^^xsd:decimal`],[4],[`000000000000000000000000000000000000c000000000470ad746ac656a0000` \ 1310500000000000000000],
  [`"7"^^xsd:decimal`],[10],[`0000000000000000000000000000000000014000000000006124fee993bc0000` \ 7000000000000000000],
  [`"1990-01-01"^^xsd:date`],[5],[`010c4fc744b4eb75863be90985df7bc0481f0208726085b3558cb2456f4c22c0` \ 19900101],
  [`"true"^^xsd:boolean`],[6],[`0106c0b7e31b76567e60984ed74f1e8730fb433824bf482f55554c2b1991ead0` \ 1],
  [`"Alex Example"`],[7],[`0000000000000000000000000000000001000211b4cc7910918f262371c4da66` \ 41967652464392859060104117672550],
  [`"Alex Examples"`],[8],[`010cd887f449b729be4b9c563fbd7ae0578de006832b6c7744a0f283464bdd70` \ 1],
  [`"1e2"^^xsd:double`],[9],[`010784350c6b26f8226c20c452073e0b129abe0fbc3e0fa0e431ba13b92b3b30` \ 0],
  [`"2026-01-01T00:00:00Z"`],[12],[`00000000000000000000000000000000020000000000000000000100000447ea` \ 9223373804080375808],
  [`"-PT1H30M"`],[14],[`0000000000000000000000000000000003ffffffffffffffffffffffffffffa6` \ `r − 90`],
  [`"chat"@fr`],[`15 + pack("fr")`],[`00000067398000000000000000000001e1000321a4c475000000000000000000` \ 63512751217513957966766300725248])

The date-time and duration use `xsd:dateTime` and `xsd:dayTimeDuration`
respectively. `"chat"@FR` and `"chat"@fr` yield identical cells.

== A.2 One birth date <sec-col-vec-one>

Use 32 salt bytes of `0x05` and omit proof instants, the holder key and
status entries. With `n=8`, page 0 has 56 zero rows. Position 1 holds `19900101`.

```
<urn:driver> <https://licensing.example/vocab#licenceNumber> "EXAMP904120AB9" .
<urn:driver> <https://schema.org/birthDate> "1990-01-01"^^<http://www.w3.org/2001/XMLSchema#date> .
<urn:driver> <https://schema.org/name> "Alex Example" .
<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://licensing.example/vocab#DrivingLicence> .
<urn:vc> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:vc> <https://www.w3.org/2018/credentials#credentialSubject> <urn:driver> .
<urn:vc> <https://www.w3.org/2018/credentials#issuer> <urn:authority:1> .
<urn:vc> <https://www.w3.org/2018/credentials#validFrom> "2026-01-01T00:00:00Z"^^<http://www.w3.org/2001/XMLSchema#dateTime> .
```

Concatenate adjacent halves and signature lines. The signature passes
#rref("COL-17") and fails with `ZKSIG_C1`.

```
type digest     0480af712b63d65bcda67a70cb6225eb bb3c8d447551e00fdad3d063fa69307a
identity digest 2b088e1f70a4c7246ae167b457b9af68 437fd40213b0238a49993e87207b159b
header digest   96efe9d4f50ce0cc9f26fc43669392ab 0cbbd0a277dc929935566bcd5f8fd492
graph digest    403d61972ce71ff27ad3abf868041275 627c2346563d655b14fcb34f0111889b
date digest     1307d4bb5216f4d1aa9b205d3b44a6afb7d0f39daa338bdd7a9d2dfc246a91d5
root_0 (k=8)    192e71c3c9d3e083d71b726aa5c6f542f5bdd5b019f5d6894b3ca40c168619bd
root_1 (k=0)    19890ede011fb0122d72491bafe597960fea68f92e8473993c8a97b20071254a
root_2 (k=0)    24e7921dc9f865ab993d66c6e1ad473f7334088eccb9b65ee38be2a7427a24af
root_3 (k=0)    0d24f74ae08376f20c0a0659ba8b2a45a72d6eea0a8d8bb87218265550c4c213
root_4 (k=0)    04aaf137db639dbd3d660c46ea1379c936a2a829a1e13fde53dd36c7a5eaed8a
t_validFrom     9223373804080375809
status digest   06c775de418e2ba72219dd7adcb419f6f587fd0174eeddb54cc9ca1894f8e45e
m               2e2f421c1f8c3b4af0c4903281ea0675d0da413c79d528d1b2d5c428f767b24f
signature       3da9c483bf4e29960e0ee40c55774349a797287cab55c1f8368d72a8774068a5
                98a605f16a7cb95a80c70793249e1af77a7abb8fdab4f8afa010fa4a00d0d905
```

== A.3 Two birth dates and proof instants <sec-col-vec-two>

Add two triples to A.2 with unchanged salt, `created=1767225599999` and
`expires=1767225600001`. For `n=10`, dates occupy positions 2 and 3.

```
<urn:driver> <https://licensing.example/vocab#ageOver18> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> .
<urn:driver> <https://schema.org/birthDate> "2010-01-01"^^<http://www.w3.org/2001/XMLSchema#date> .

date digest     122c006fb4af7e54d889d5e7e84ace59ca82487182fd92d8e1f018583ef29663
root_0 (k=10)   14e75d834927d6a1fa0fbae3593b0c835be1a2c8740f27b8020fe8bd4a226310
t_created       9223373804080375808
t_expires       9223373804080375810
m               2eb4caf8800761cee67c4175e9a53a50ca4e9f64c405d5b72a2716ef685e3f74
```

== A.4 Predicate pages <sec-col-vec-pages>

Remove A.2's birth date and add the ten triples below.
Use 32 salt bytes of `0x01` and no proof instants (`n=17`).

```
<urn:s0> <urn:payments:account> <urn:a0> .
<urn:s0> <urn:payments:amount> "1250.00"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s0> <urn:payments:category> <urn:g0> .
<urn:s0> <urn:payments:returned> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> .
<urn:s1> <urn:payments:account> <urn:a1> .
<urn:s1> <urn:payments:amount> "1250.00"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s1> <urn:payments:category> <urn:g0> .
<urn:s2> <urn:payments:account> <urn:a2> .
<urn:s2> <urn:payments:amount> "1310.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s2> <urn:payments:category> <urn:g1> .

root_0 (k=17)   08df62acb47e3c6c4865ea7f3bae0294d3d68ec15bc3de0b84713a8c910d550f
root_1 (k=3)    27a76756af3d30c8e97c1d4015e50bde8dda537dc87f560a62fe42baf8c3abab
root_2 (k=3)    0b67946c234a5255ed445ddc0bc580a221278a945e0a724f3a35d9a8271265dd
root_3 (k=1)    245b14a78fafe28d748cc25ef96708d95c9e055be1338179514bc196d6c042e7
root_4 (k=3)    23e33992ec863d5112115b63ccb52a613487776aeee6ea91b7140d2392269b49
date digest     0ddcc2d8d8062d6694e556e8c3b296704f080d81cbf8a1b91e15399f78f72dcc
m               23a589c6ca3acf4dd663b36d39c3536ea264f6a6c50060b18a13f0599e2ba349
```

== A.5 Holder key and status entries <sec-col-vec-checks>

Add the fifteen triples below to A.2 (`n=23`). Use the proof instants
from A.3, 32 holder seed bytes of `0x02` and 32 salt bytes of `0x01`.

```
<urn:driver> <https://www.w3.org/2018/credentials#confidenceMethod> _:c14n1 .
<urn:vc> <https://www.w3.org/2018/credentials#credentialStatus> _:c14n0 .
<urn:vc> <https://www.w3.org/2018/credentials#credentialStatus> _:c14n2 .
_:c14n0 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .
_:c14n0 <https://www.w3.org/ns/credentials/status#statusListCredential> <https://list.example/license> .
_:c14n0 <https://www.w3.org/ns/credentials/status#statusListIndex> "7" .
_:c14n0 <https://www.w3.org/ns/credentials/status#statusPurpose> "revocation" .
_:c14n0 <https://www.w3.org/ns/credentials/status#statusSize> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
_:c14n1 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://w3id.org/security#Multikey> .
_:c14n1 <https://w3id.org/security#publicKeyMultibase> "f8180c00111de99fd98c5246578f5a7b4c2ac04c759e3bcd020ffb25fdb142e66789a3162222587a88996e6d4bdbbcf286186861d16d1fa84a2f81fc2a454933bccb03305"^^<https://w3id.org/security#multibase> .
_:c14n2 <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> .
_:c14n2 <https://www.w3.org/ns/credentials/status#statusListCredential> <https://list.example/license> .
_:c14n2 <https://www.w3.org/ns/credentials/status#statusListIndex> "1" .
_:c14n2 <https://www.w3.org/ns/credentials/status#statusPurpose> "suspension" .
_:c14n2 <https://www.w3.org/ns/credentials/status#statusSize> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
```

```
holder key x    11de99fd98c5246578f5a7b4c2ac04c759e3bcd020ffb25fdb142e66789a3162
holder key y    222587a88996e6d4bdbbcf286186861d16d1fa84a2f81fc2a454933bccb03305
URL digest      330eeb1464e3de8233a80f12f433748c 5fb6d80897c3493fc5975807e9cfec88
status digest   105c5018eb34e45fb8c0c97e0416e6afa02315ee0abdb06fa0b24594d16fccf7
root_0 (k=23)   014ad69d43dbc32deb4792bfefa954dd7cb9a686c150d54ffa308259b26910aa
m               038f960fc30e0b867e9cd59d7cf04cb9fd75586935efca2de65afc3e3826cbd3
```

== A.6 Vector index <sec-col-vec-index>

#tab((auto,auto,1fr),[Computed vectors],([ID],[Operation],[Coverage]),
  [A.1],[#rref("COL-9")],[Thirteen cell families],
  [A.2],[Projection, #rref("COL-11")–#rref("COL-17")],[Digests, empty pages and status, `m`, signature],
  [A.3],[#rref("COL-12"), #rref("COL-13")],[Two dates, proof time codes],
  [A.4],[#rref("COL-10"), #rref("COL-11")],[Four nonempty predicate roots],
  [A.5],[#rref("COL-13"), #rref("COL-14")],[Holder key, URL and status digests])

#cite("ZKSPARQL-IMPL") tracks repository tests and planned vectors.
No computed vector covers the JSON document or `proofValue`.

= Appendix B. Requirement index <sec-col-req-index>

#tab((auto,1fr,1fr),[Active requirements. For O, #rref("COL-9") covers encoded request terms, #rref("COL-12") date column reads and #rref("COL-14") status checks.],
  ([ID],[Section],[Classes]),
  [#rref("COL-1")],[@sec-col-conformance],[All],
  [#rref("COL-2")],[@sec-col-registry],[I/V/O],
  [#rref("COL-3")],[@sec-col-companion],[I],
  [#rref("COL-4")],[@sec-col-companion],[D/I/V],
  [#rref("COL-5")],[@sec-col-proof],[D/I/V],
  [#rref("COL-6")],[@sec-col-proof],[D/I/V],
  [#rref("COL-7")],[@sec-col-proof],[I/V/O],
  [#rref("COL-8")],[@sec-col-schema],[D/I/V],
  [#rref("COL-9")],[@sec-col-cells],[I/V/O],
  [#rref("COL-10")],[@sec-col-pages],[I/V],
  [#rref("COL-11")],[@sec-col-pages],[I/V/O],
  [#rref("COL-12")],[@sec-col-date],[I/V/O],
  [#rref("COL-13")],[@sec-col-checks],[I/V],
  [#rref("COL-14")],[@sec-col-checks],[I/V/O],
  [#rref("COL-15")],[@sec-col-message],[I/V],
  [#rref("COL-16")],[@sec-col-message],[I/V/O],
  [#rref("COL-17")],[@sec-col-message],[I/V/O],
  [#rref("COL-18")],[@sec-col-message],[I],
  [#rref("COL-19")],[@sec-col-algorithms],[I/V],
  [#rref("COL-20")],[@sec-col-transformation],[I/V],
  [#rref("COL-21")],[@sec-col-create],[I],
  [#rref("COL-22")],[@sec-col-verify],[V],
  [#rref("COL-23")],[@sec-col-verify],[V],
  [#rref("COL-24")],[@sec-col-verification],[V],
  [#rref("COL-25")],[@sec-col-opening],[O],
  [#rref("COL-26")],[@sec-col-opening],[O],
  [#rref("COL-27")],[@sec-col-opening],[O],
  [#rref("COL-28")],[@sec-col-opening],[O],
  [#rref("COL-29")],[@sec-col-opening],[O/M],
  [#rref("COL-30")],[@sec-col-opening],[O/M],
  [#rref("COL-31")],[@sec-col-opening],[O],
  [#rref("COL-32")],[@sec-col-labels],[I/V/O],
  [#rref("COL-33")],[@sec-col-companion],[H],
  [#rref("COL-34")],[@sec-col-instantiate],[I/V],
  [#rref("COL-35")],[@sec-col-opening],[O],
  [#rref("COL-36")],[@sec-col-binding],[O/M],
  [#rref("COL-37")],[@sec-col-checks],[O/M],
  [#rref("COL-38")],[@sec-col-opening],[M],
  [#rref("COL-39")],[@sec-col-cells],[I/V/H],
  [#rref("COL-40")],[@sec-col-cells],[I/V/H],
  [#rref("COL-41")],[@sec-col-opening],[H/O],
  [#rref("COL-42")],[@sec-col-link],[I/V/H],
  [#rref("COL-43")],[@sec-col-link],[I/V/O],
  [#rref("COL-44")],[@sec-col-link],[H/V],
  [#rref("COL-45")],[@sec-col-link],[H],
  [#rref("COL-46")],[@sec-col-link],[H/V],
  [#rref("COL-47")],[@sec-col-link],[O/V])

= Appendix C. Revision history <sec-col-revisions>

This section is non-normative.

Revision `e0f7e5a8c` of the 16 December 2026 release replaces
`schnorr-poseidon2-columns-v1` and `LICENCE1` with
`schnorr-poseidon2-columns-v2` and `LICENCE2`, adds #rref("COL-39")–#rref("COL-47")
and recomputes Appendix A. Issuers need to reissue v1 credentials.

= References <sec-col-refs>

== Normative references <sec-col-refs-normative>

#references((
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("SHACL", [Knublauch, H.; Kontokostas, D. (eds). #emph[Shapes Constraint Language
    (SHACL)]. W3C Recommendation, 20 July 2017. https://www.w3.org/TR/2017/REC-shacl-20170720/.]),
  ("VC-DATA-INTEGRITY", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Longley, D.; Bernstein, G.
    (eds). #emph[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project. #emph[Poseidon2 Signature Algorithms for
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-signature-algorithms`, #link("../zk-signature-algorithms/").]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-term-encodings`, #link("../zk-term-encodings/").]),
  ("ZKSPARQL-EXACT-METHOD", [The sparq project. #emph[Exact Proof Method for SPARQL Query
    Answers]. Unofficial draft. Published on this site as `zksparql-exact-method`,
    #link("../zksparql-exact-method/").]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this site as
    `zksparql-answers`, #link("../zksparql-answers/").]),
))

== Informative references <sec-col-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 16 December 2026. Published on this
    site as `zk-merkle-cryptosuite`, #link("../zk-merkle-cryptosuite/").]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 16 December 2026. Published on this
    site as `zksparql-implementation-report`,
    #link("../zksparql-implementation-report/").]),
))
