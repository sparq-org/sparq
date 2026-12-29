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
  `schnorr-poseidon2-columns-v3` Data Integrity proof. The issuer signs a
  fixed, salted projection of the graph (§3.3) and issues the credential
  alongside a base credential (§2.1). SPARQL proofs authenticate selected
  pages, dates, check fields and additional columns against the signature. Section 3.8 adds
  two PROVISIONAL native suites.
]

#sotd()

This research prototype has had no external security audit. It depends on
four drafts, #cite("ZKSPARQL-ANSWERS") (“Answers”) for profiles, modes and
premises, #cite("ZK-TERM-ENCODINGS") (“ENC”) for keys, Poseidon2 and labels,
#cite("ZK-SIGNATURE-ALGORITHMS") (“SIG”) for signatures and
#cite("ZKSPARQL-EXACT-METHOD") (“EXACT”) for proof methods (§§3.7–3.8)
and commitment bases (§4).
#cite("RDF12-CONCEPTS") is a Candidate Recommendation.

This draft follows engine revision `e1bba45cd` (`schnorr-poseidon2-columns-v3`
and the six column schemas of Table 3).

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

#tab((1fr,4fr),[Where Answers calls this suite's algorithms],([Role],[Operation]),
  [Issuer],[Create Proof],
  [Holder service],[Verify Proof during Obtain Credential Graph #msec("sec-profile-columns"), then #rref("COL-33")],
  [Proof method],[Column opening (§3.7) in hidden and revealed modes],
  [Verifier],[In revealed mode, run Signature Verification on records (#msec("sec-alg-records")) or Verify Proof through Obtain Credential Graph on whole credentials (#mreq("VCQ-MOD-3")).])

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
  [#msec("sec-shapes"), #msec("sec-modes")],[Shape, hidden and revealed modes],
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
  [I],[Issuing processor implementing Create Proof],[Signs more triples than the schema capacity #rref("COL-8")],
  [V],[Verifying processor implementing Verify Proof and Signature Verification],[Accepts 95 proof bytes #rref("COL-6")],
  [H],[Holder service for columnar credentials],[Pairs different issuers #rref("COL-33")],
  [O],[#dfn[Column opening], a method component authenticating one credential's data against its signed message],[Attributes a birth date to the credential subject from dates alone #rref("COL-36")],
  [M],[Method specification defining such an opening],[Omits the access plan #rref("COL-30")])

Each class in a slash-separated list shares the stated duty.
A product conforms when it meets all requirements for its class in Table 11.

#rid("COL-1") Claims MUST name the class, column schema (§1.3) and, for I/V,
the #rref("COL-20") limits.

== Identifiers <sec-col-registry>

A #dfn[column schema] fixes a query-independent layout (Table 3).
Read its eight ASCII identifier bytes as an unsigned big-endian integer `schema`.
Capacity is the maximum number of triples per credential or rows per page (§2.3).

#rid("COL-2") I/V MUST process `schnorr-poseidon2-columns-v3` proofs using
§§3.1–3.6. The schema identifier fixes the ordered page list, the capacities and
the additional columns. I/V/O MUST NOT use an unlisted schema or change cell
encodings (§2.4), pages, digests, message layout or challenge without a new
cryptosuite identifier. All other schema words and the suites
`schnorr-poseidon2-columns-v1` and `schnorr-poseidon2-columns-v2` are reserved.
I MUST NOT issue under them.

#tab((auto,auto,1.6fr,2.2fr),[Closed schema registry. Every schema has the credential type
  `https://licensing.example/vocab#DrivingLicence` and the date predicate `schema:birthDate`.],
  ([Identifier],[Capacity],[Text and IRI limits #rref("COL-40")],[Additional columns (§2.10)]),
  [`LICENCE3`],[64],[Short],[None],
  [`LICWIDE3`],[256],[Wide],[None],
  [`NUMERIC4`],[256],[Wide],[Comparison keys #rref("COL-49")],
  [`INDEXED3`],[256],[Wide],[Two directories #rref("COL-50")],
  [`TEXTMAP1`],[256],[Wide],[Twelve name views #rref("COL-51")],
  [`IRIPATH2`],[256],[Wide],[Three reference columns #rref("COL-52")])

All schemas share the following ordered pages. `NUMERIC4` reduces the capacity of
pages 1, 2, 6 and 7 to 2.

#table(columns:(auto,2.4fr,auto,auto,2.4fr,auto),
  table.header([*Page*],[*Predicate*],[*Capacity*],[*Page*],[*Predicate*],[*Capacity*]),
  [0],[All triples],[Schema],[6],[`urn:payments:p`],[8],
  [1],[`urn:payments:account`],[8],[7],[`urn:payments:q`],[8],
  [2],[`urn:payments:amount`],[8],[8],[`urn:payments:next`],[8],
  [3],[`urn:payments:returned`],[8],[9],[`rdf:first`],[8],
  [4],[`urn:payments:category`],[16],[10],[`rdf:rest`],[8],
  [5],[`schema:name`],[16],[],[],[])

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
`type=DataIntegrityProof`, `cryptosuite=schnorr-poseidon2-columns-v3`,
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
canonical quads at schema capacity. Page `i≥1` holds every triple with the
predicate of page `i` (§1.3) in page-0 order.

#rid("COL-8") I MUST choose one Table 3 schema whose type the root has.
D MUST keep `n` and each listed predicate's triple count within that schema's
page capacities and satisfy its #rref("COL-40") limits. I MUST refuse violations.
The signed message contains the schema word (#rref("COL-16")), and Verify Proof
determines the schema from it (#rref("COL-22")).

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
For a number `v`, `B` means `abs(v)·10^18<2^125`. Let `N=2^236`.

#tab((1fr,4fr,2fr,2.6fr),[Cells. Unprefixed datatypes use `xsd:`. A dash denotes a hashed identity.],
  ([F],[Term],[V],[Reversible identity]),
  [1],[IRI],[0],[For ≤30 bytes, `2^241` plus unsigned big-endian UTF-8 right-padded to 30 bytes with zeros],
  [2],[Canonically labelled blank node],[0],[—],
  [3],[`integer`, optional sign then digits, B],[`v·10^18`],[`N+2^126+V` for the canonical form only],
  [4],[`decimal`, optional sign, optional digits, point and 1–18 written fractional digits including trailing zeros, B],[`v·10^18`],[`N+3·2^126+V` for the canonical form only],
  [10],[`decimal`, optional sign, digits and an optional final point, B],[`v·10^18`],[`N+5·2^126+V` for the canonical form only],
  [5],[`date` exactly `YYYY-MM-DD`, nonzero year, key class `0x08`],[`datecode`],[—],
  [6],[`boolean` `true,1,false,0`],[1,1,0,0],[—],
  [7],[`string` ≤12 bytes],[`pack(lexical form)`],[`2^120+V`],
  [8],[Other `string`],[1],[—],
  [12, 13],[`dateTime` `YYYY-MM-DDThh:mm:ss` with an optional fraction of 1–3 digits, nonzero year, hour ≤23. Family 12 adds `Z` or `±hh:mm` through `14:00` (key class `0x03`). Family 13 has no suffix (key class `0x04`).],[First eight column key payload bytes, unsigned big-endian],[`2^121+c`],
  [14],[`dayTimeDuration` `PT0S` or a prefix (`PT` or `-PT`) followed by `hH`, `mM` or both in order, `1≤h≤14`, `1≤m≤59` without leading zeros],[Signed minutes],[`2^122+V`],
  [`15+pack(l)`],[Lowercased language tag `l` and lexical form each ≤12 bytes],[`pack(lexical form)`],[`2^120+V+F·2^125`],
  [11],[Other language-tagged literal],[0 for an empty lexical form, otherwise 1],[—],
  [9],[Remaining literal],[0],[—])

Family 15 without a tag is reserved for doubles computed by a method
(#exact("EXACT-32")). No signed cell uses it.

Canonical forms in families 3 and 10 use `-` only for negative numbers
and omit leading zeros and a final point. Family 4 appends a point and a fraction without
trailing zeros, using `.0` for integers. For families 12 and 13, use
`c=year+2^14·month+2^18·day+2^23·hour+2^28·minute+2^34·second`
`+2^40·z+2^42·oh+2^46·om+2^52·ms+2^62·f`.
Set `z` to 0, 1, 2 or 3 for no suffix, `Z`, `+` or `-`, respectively.
Offset hours `oh` and minutes `om` are zero for no suffix or `Z`. The fraction has
`f` written digits (zero if absent) and denotes `ms` milliseconds.

#rid("COL-39") The only admitted family 9 literal is the object of
`sec:publicKeyMultibase` with datatype `sec:multibase` that encodes a key under
#rref("COL-7"). I MUST refuse issuance and V/H MUST refuse import of a graph
containing any other family 9 literal. Verify Proof then returns failure.

#rid("COL-40") I/V/H MUST enforce these limits at issuance and import.
Lengths count UTF-8 bytes. The #rref("COL-39") key literal has no text limit.

#table(columns:(auto,1.4fr,1.6fr),
  table.header([*Triples*],[*Short limits (`LICENCE3`)*],[*Wide limits (all other schemas)*]),
  [All],[IRIs ≤256 bytes, lexical forms and language tags ≤128 bytes each],[As for short limits],
  [Families 3, 4, 10],[`abs(v)·10^18<2^96`],[`abs(v)·10^18<2^123`],
  [Page 5],[Family 7 objects],[Family 7 or 8 objects],
  [Pages 1–4],[IRIs ≤30 bytes, object families outside `{8,9,11,14}`],[No further limit],
  [Pages 2–4],[No blank subjects or objects],[As for short limits],
  [`NUMERIC4` page 1],[Not applicable],[IRI subjects and objects],
  [`NUMERIC4` pages 2, 6, 7],[Not applicable],[IRI subjects and object families `{3,4,10}`])

== Pages <sec-col-pages>

#rid("COL-10") I/V MUST encode each triple `(s,p,o)` as the #dfn[row]
`(id(s),F(s),id(p),id(o),F(o),V(o))`, where `id` denotes identity.
Use canonical N-Quads line order and pad with all-zero rows to capacity.

#rid("COL-11") Page `i` with `k` triples and capacity `c` MUST have root
`P(EXACTTB2,i,k,row_0,…,row_(c−1))` with rows flattened in order.
`NUMERIC4` appends the #rref("COL-49") keys to the arguments of four pages.

== Date column <sec-col-date>

#rid("COL-12") Date predicate objects MUST have family 5.
The #dfn[date column] holds `c` codes, where `c` is the schema capacity.
Set `code_j` to the object's `datecode` for each date predicate row `j<n`
and to zero elsewhere, including beyond capacity.
Pack seven codes per word, `w_i=Σ(k=0..6) code_(7i+k)·2^(32(6−k))`.
The date digest is `P(EXACTBD1,w_0,…,w_(ceil(c/7)−1))`, with 10 words for
capacity 64 and 37 words for capacity 256.

#rid("COL-48") The #dfn[subject date] MUST be the `datecode` of the date predicate
triple whose subject is the credential subject, provided that the root has exactly
one `cred:credentialSubject` and that node is the subject of exactly one date
predicate triple. Otherwise the subject date is zero.

== What the columns bind <sec-col-binding>

The signature asserts that the signed values match Projection (§3.3).
The date column covers the dates of every subject. A nonzero code binds the
date, position and predicate, and page 0 binds the subject #cite("ZKSPARQL-SECURITY").
The subject date refers to the credential subject alone.

#rid("COL-36") O MUST read page 0 with the date column unless all three
conditions hold.

+ The codes alone determine each credential's answer.
+ Exactly one triple pattern uses the date predicate.
+ Its subject is a variable absent from every other pattern and from
  all expressions and projections.

For a named, constrained or joined subject, O MUST evaluate page 0 using
family 5 values or the method MUST refuse the query. For the birth date of the
credential subject, O can instead require a nonzero subject date and compare it.
Zero gives no information about the credential's dates. M MUST justify why each plan's pages and fields suffice
(#mreq("VCQ-DAT-4")).

== Check fields <sec-col-checks>

#rid("COL-13") I/V MUST derive the #dfn[check fields] (four time codes,
holder key and status entries) from the graph and proof options
(#msec("sec-credential-checks")). Any failed condition aborts Projection.

+ The root permits at most one `cred:validFrom` and one `cred:validUntil`.
  Require family 12 (zoned) and the lexical pattern of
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
digest from the entries read. I MUST issue and V/H MUST import a graph only
if Table 5 accepts each `status:statusSize` value for issuance. An answer
then relies on CA1 for the size of an entry (#rref("COL-38")).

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
type=SHA-256("EXACTTY1"||"LICENCE3"||frame(credentialType))
identity=SHA-256("EXACTID1"||frame(issuer)||frame(vm))
graph=SHA-256(doc)
residual=SHA-256("EXACTRS1"||u8(j)||frame(line_j)||…)
header=SHA-256("EXACTHD1"||frame(suite)||type||frame(config)
               ||frame(root)||graph||residual||frame(term)||…)
```

The type digest contains the word `LICENCE3` under every schema.

#rid("COL-16") The signed message MUST be the field element `m` computed
from these arguments. `extra` lists the additional roots of §2.10 in order:
none for `LICENCE3`, `LICWIDE3` and `NUMERIC4` (35 arguments), two for `INDEXED3` (37),
three for `IRIPATH2` (38) and twelve for `TEXTMAP1` (47).
`A_x,A_y` are the issuer key coordinates. The #dfn[message bytes] are `fieldBytes(m)`.

```
m=P(EXACTMS5,schema,type_hi,type_lo,identity_hi,identity_lo,
    A_x,A_y,salt_hi,salt_lo,header_hi,header_lo,n,date digest,
    graph_hi,graph_lo,t_validFrom,t_validUntil,t_created,t_expires,
    h_x,h_y,status digest,subject date,root_0,…,root_10,extra)
```

#rid("COL-17") Signing and verification MUST follow #sig("SIG-1") on `m`
with challenge `P(EXACTSC1,R_x,R_y,A_x,A_y,m) mod L`.
#sig("SIG-1") permits fresh draws. A signer deriving the nonce MUST set
`k'=P(EXACTSN1,a,m)` and `k=k' mod L`. On zero, retry with `P(EXACTSN1,k',m) mod L`.

#rid("COL-18") I MUST draw a fresh, single-use salt uniformly from all
32-byte strings with a cryptographically secure generator. // privacy-claims-allow: a requirement on the random source, not a privacy or soundness claim

== Additional columns <sec-col-extra>

The issuer derives these columns from the graph alone. They do not depend on a query.

#rid("COL-49") Under `NUMERIC4`, pages 1, 2, 6 and 7 MUST append one
#dfn[subject key] per row position after the last row. Pages 2, 6 and 7 MUST then
append one #dfn[quantity key] per row position. An all-zero row has all-zero keys.
Split each buffer below into unsigned big-endian integers of 30 bytes and compare
keys lexicographically by word.

#table(columns:(auto,auto,1fr),
  table.header([*Key*],[*Words*],[*Buffer, zero in every remaining byte*]),
  [Subject],[9],[UTF-8 bytes of the subject IRI from byte 0 of 270 bytes],
  [Quantity, canonical `xsd:integer` in `0…2^30−1`],[5],[Byte 0 is 2. Bytes 1–4 hold the value as an unsigned big-endian integer. The buffer has 150 bytes.],
  [Quantity, any other family 3, 4 or 10 object],[5],[Byte 0 is 1. The lexical form starts at byte 1. Byte 129 is 1 for `xsd:integer` and 0 for `xsd:decimal`. The buffer has 150 bytes.])

#rid("COL-50") Under `INDEXED3`, I/V MUST compute one #dfn[directory] of page-0
rows by subject (`d=0`) and one by predicate (`d=1`). Directory 1 leaves out the
predicates of pages 1–10.

+ Group the rows by the identity of their subject or predicate, keeping page-0
  order within a group. Refuse a group of more than 8 rows. Add one empty group
  with key 0 and sort the groups by key as integers.
+ For each group compute a leaf
  `P(EXACTLP1,d,k,lower,upper,row_0,…,row_7)`, where `k` counts its rows and zero
  rows fill the remaining positions. `lower` is the group's key. `upper` is the next
  group's key, or `2^249` for the last group.
+ Append zero leaves up to 512. Hash adjacent pairs with
  `P(EXACTND1,left,right)` through nine levels.

`extra` holds the roots of directories 0 and 1.

#rid("COL-51") Under `TEXTMAP1`, I/V MUST compute twelve #dfn[name views] over the
`k` rows of page 5. Let `x` be the object's lexical form and `t` be `x` without
leading and trailing space, tab, carriage return and line feed. View `v` has root
`P(TXTNAME1,v,k,data)`, where `data` lists the entries of the 16 row positions in
order and has zero words from position `k`.

#table(columns:(auto,auto,1fr),
  table.header([*v*],[*View*],[*Result term*]),
  [0, 1],[Upper, Lower],[Simple literal with the uppercase or lowercase mapping of `x`],
  [2],[Length],[`xsd:integer` count of Unicode scalar values in `x`],
  [3],[Integer],[Canonical `xsd:integer` for `t`, an optional sign then digits, in `−2^63…2^63−1`],
  [4],[Boolean],[`true` for `true` or `1`, `false` for `false` or `0`, from `t`],
  [5],[Decimal],[Canonical `xsd:decimal` for a lexically valid `t`. The result has at least one digit on each side of the point. The signed integer formed by all its written digits lies in `−2^127…2^127−1`.],
  [6, 7],[Double, Float],[`xsd:double` or `xsd:float`. Keep `t` if it satisfies the Integer rule. Otherwise use the floating-point form below for a lexically valid `t`.],
  [8],[DateTime],[`xsd:dateTime` with lexical form `t` if valid],
  [9],[IRI],[The IRI `x` if absolute under #cite("RFC3987")],
  [10, 11],[Bytes, Tail],[No term. A 128-byte buffer of value `0xff` holds the bytes of `x` at its start (view 10) or its end (view 11).])

Valid lexical forms of views 6 and 7 are decimal and exponent notation, `INF`,
`+INF`, `-INF` and `NaN`. Round `t` once, directly to the target precision, to the
nearest value and ties to even. The #dfn[floating-point form] has the fewest digits
that read back to this value and, among these, lies closest to it. Write one nonzero
digit, a point and further digits only if there are any, then `E` and the exponent
without plus sign or leading zeros (`1E2`, `1.5E-7`). Zero is `0E0` or `-0E0`. A
value beyond the finite range is `INF` or `-INF`.

A term entry is one word: 1 plus the first 30 bytes, as a big-endian integer, of
`SHA-256("TXTTERM1"||frame(t'))`, where `t'` is the result in canonical N-Triples
syntax. An input without a result has entry 0. A byte entry is five words, the
unsigned big-endian integers of the buffer's 31-, 31-, 31-, 31- and 4-byte parts.

Views 0 and 1 use the full case conversions `toUppercase` and `toLowercase` of Unicode
17.0.0 (#cite("UNICODE17"), section 3.13) with the unconditional and `Final_Sigma`
mappings of `SpecialCasing.txt`, no locale-specific mapping and no normalization.
The uppercase of `ß` is `SS`. Another Unicode version needs a new schema word.

#rid("COL-52") Under `IRIPATH2`, I/V MUST compute three #dfn[reference columns] over
the lexical forms `x` of page 5. Column `v` has root
`P(IRIREF02,v,k,selector_0,suffix_0,…,selector_15,suffix_15)` with zero pairs from
position `k`. Resolve `x` as an IRI reference (#cite("RFC3986") §5.2,
#cite("RFC3987")) against the fixed base of column `v`.

#table(columns:(auto,1fr),
  table.header([*Column*],[*Fixed base*]),
  [0],[`v:x`],
  [1],[`v:/x`],
  [2],[`v://h/` followed by 43 copies of a segment of 129 tildes and `/`, then `x`])

Take the first matching row. `suffix` is 1 plus the first 30 bytes, as a
big-endian integer, of `SHA-256("IRIPART1"||frame(s))`.

#table(columns:(auto,2fr,2fr),
  table.header([*Selector*],[*Reference `x`*],[*`s`*]),
  [1],[Absolute IRI],[`x` unchanged],
  [0],[No valid resolution, including an authority-free result whose path starts with `//`],[None (`suffix=1`)],
  [4],[Empty or starting with `#`],[`x`],
  [3],[Starting with `?`],[`x`],
  [2],[Any in columns 0 and 1, or starting with `//`],[Resolved IRI after `v:`],
  [5],[Starting with `/` in column 2],[Resolved IRI after `v://h`],
  [`6+u`],[Any other in column 2, where exactly `43−u` copies of the segment follow `v://h/` in the resolved IRI],[Resolved IRI after these copies])

A method that resolves `x` against a requested BASE (#exact("EXACT-48")) MUST
derive the #dfn[candidate words] of a result as follows.

+ Take column 2 for a BASE with authority, column 1 for another BASE whose path
  starts with `/` and column 0 otherwise.
+ For the selectors 1 to 4, in column 2 also 5 to 49, derive in this order the prefix
  of the BASE that is empty (1) or ends after the scheme's colon (2), the path (3),
  the query (4) or the authority (5). For `6+u` resolve `./` and `u` copies of `../`
  against the BASE. Keep the first occurrence of each distinct prefix.
+ The first word is 1 if the result is unbound, else 0. Each kept prefix adds the
  `suffix` of the rest of the result after the prefix, or 0 if the result is unbound
  or does not start with the prefix.

The signed `suffix` equals the word that the signed `selector` designates.

= Algorithms <sec-col-algorithms>

Native suites (§3.8) share §§2.3–2.8, Projection and column opening.
They use the schema `LICENCE3`.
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
  (#cite("RDF-CANON") Appendix A). Limit the canonical N-Quads `doc` to 524,288 bytes.
+ Return `doc,credentialGraph`.

#rid("COL-20") I/V MUST set and declare limits on context count and total
size, document member and element counts, and Hash N-Degree Quads calls
and attempted permutations.

== Projection <sec-col-projection>

Projection takes `doc,credentialGraph,options,schema` and uses the caller's error.

+ Require only default-graph quads in `doc`. Determine `n` from `doc`.
  Require #rref("COL-8") for `schema`.
+ Compute cells (#rref("COL-9")), then enforce #rref("COL-39") and
  #rref("COL-40"). Compute rows, page roots, the date column and digest, the subject
  date, check fields using `options`, the status digest (#rref("COL-10")–#rref("COL-14"),
  #rref("COL-48")) and the additional columns of `schema` (§2.10).
+ Return the #rref("COL-15") digests, `n` and step 2 outputs except standalone cells.

== Create Proof <sec-col-create>

#rid("COL-21") I MUST create a proof from `unsecuredDocument`, `options` and the
configured `schema`.
Propagate `PROOF_TRANSFORMATION_ERROR` from Transformation. Every other
failure raises `PROOF_GENERATION_ERROR`.

+ Require `options` to satisfy #rref("COL-5") with `proofValue` omitted.
+ Obtain `keyPair` for `options.verificationMethod`. Require a private key
  and a public key satisfying #rref("COL-7").
+ Run Transformation on `unsecuredDocument,options`, obtaining `doc,credentialGraph`.
  Run Check Shapes on `credentialGraph`.
+ Run Projection on `doc,credentialGraph,options,schema`.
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
+ In steps 4–10, propagate `PROOF_TRANSFORMATION_ERROR` and return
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
+ For each Table 3 schema in table order, or only for the schema that the caller
  supplies, run Projection on `doc,credentialGraph,proofOptions,schema` and compute
  the message bytes `message` from the projection, `salt` and `publicKey`
  (#rref("COL-16")). A failed Projection excludes that schema. Stop at the first
  schema for which Signature Verification on `message,signature,publicKey` returns
  true. Require such a schema.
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
  [Subject date],[Private, read under #rref("COL-36")],
  [Each page root],[#rref("COL-26") if read, otherwise opaque],
  [Each additional root],[#rref("COL-53") if read, otherwise opaque])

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
For `NUMERIC4` keys, require all-zero words at every all-zero row.

#rid("COL-53") O MUST authenticate each additional column that it reads.

+ For a directory lookup of a constant identity `q`, take one leaf with
  `lower≤q<upper` and recompute its hash and the nine-level path to the root.
  Require `k` live rows followed by zero rows. O MUST NOT look up a predicate of
  pages 1–10 in directory 1. For every other constant the leaf holds every page-0
  row with that subject or predicate, or none if `lower≠q`. Apply the
  complete triple pattern to its rows. These rows can replace page 0 for a
  pattern with that constant.
+ For a name view or reference column, also read page 5, take `k` from it and
  recompute the root over all 16 row positions.

#rid("COL-27") When O reads the date column, it MUST take one code per
position up to the page-0 capacity, including padding.
Require each nonzero code to precede position
`n` and represent a valid proleptic Gregorian `YYYYMMDD` with year 1–9999.
Recompute the #rref("COL-12") digest. The exact method replaces the second sentence by #exact("EXACT-50").

#rid("COL-28") O combining rows across credentials MUST hash signed rows
before adding `j+1` to every blank-node identity in credential slot `j`
(#enc("ENC-8")), or the scope of #exact("EXACT-50"). O MUST NOT admit more than 15 slots.

#rid("COL-29") O MUST use identities after the #rref("COL-28") slot
addition for term equality (#enc("ENC-8")) and read values only as Table 7 permits.
O MUST decide a #mreq("VCQ-ANS-7") value comparison by identity alone
only when term and value equality coincide for the operands.
If neither values nor identities suffice, the method MUST refuse the
comparison and M MUST list the exclusion (#mreq("VCQ-ANS-6")).
Compare and add families 3, 4 and 10 as signed integers `v·10^18`.
Computed results satisfy `B`. A comparison can test `x<y` as
`x−y+2^126<2^126` on unsigned field representatives.

#tab((1.5fr,2.3fr,2.8fr),[Permitted operations],([Operation],[Value families],[Identity alone]),
  [Term equality, joins, `DISTINCT`],[None],[Always],
  [`=`, `!=`],[Within `{3,4,10}`, `{5}`, `{6}`, `{7}`, `{12,13}` or one packed language family. At Create step 8, #exact("EXACT-39") treats comparisons between families 12 and 13 as query exclusions.],[IRIs, blank nodes, different term kinds, pairs of `xsd:string` or language-tagged literals. For unrecognized datatypes, identical terms compare equal and other comparisons yield an error.],
  [`<,>,<=,>=`],[As for `=`],[Never],
  [Exact `ORDER BY`],[`(3,4,10)<6<(12,13)<5<7`, then packed language families. At equal keys a family 13 value precedes a family 12 value.],[Ties follow #exact("EXACT-46").],
  [Arithmetic],[3, 4 and 10],[Never],
  [Effective Boolean value],[3, 4, 6, 7 and 10. Family 8 is always true.],[Never])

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
#rref("COL-31") and make S1 and S4 (#msec("sec-statement")) conditional on CA1, S1 where
it relies on graph digest comparison (#mreq("VCQ-DAT-5")) and S4 where it relies on status entries (#rref("COL-37")).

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
  [`ed25519-columns-link-v3`],[Strict Ed25519 (#enc("ENC-13")) with #enc("ENC-12") keys],[32/64],
  [`mldsa44-columns-link-v3`],[Pure ML-DSA-44, `ML-DSA.Verify` with an empty context string #cite("FIPS204")],[1312/2420])

The #dfn[linkable method] `urn:sparq:vcq:method:exact-g16-linkable:compact:v3` builds on the exact method (#exact("EXACT-42")). It supports these two suites with listed keys in revealed mode and no other row of #msec("sec-profile-registry") (#mreq("VCQ-MTH-8")).

#rid("COL-43") The typed key selects the suite. I/V/O MUST use its
identifier as `suite` in #rref("COL-15") and below.

+ Replace `EXACTHD1` with `LINKHDR1` in the header and `EXACTMS5` with
  `LINKMSG2` in #rref("COL-16").
+ Replace `A_x,A_y` in the message and authorization row (#exact("EXACT-41"))
  with the halves of `SHA-256("LINKKEY1"||frame(suite)||frame(rawKey))`.
+ I MUST sign and V MUST verify `SHA-256(suite)||fieldBytes(m)`.

#rid("COL-44") H/V MUST accept a request for a native suite only under
all three conditions. H/V MUST NOT fall back to the hidden method.

+ The request names mode `revealed` and
  `urn:sparq:vcq:method:exact-g16-linkable:compact:v3`.
+ It pins one issuer, one verification method IRI and one valid
  issuer key of type `NativeIssuerKey` (#mreq("VCQ-REQ-10")) for that suite, which `cryptosuite` lists. The key uses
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
+ In the #exact("EXACT-42") binding word, use the new digest halves,
  replace `EXACTST2` with `LINKSTM1` and insert each recomputed `m` in
  order before the release words.

= Domain labels <sec-col-labels>

#rid("COL-32") I/V/O MUST use the labels and encodings in #esec("tab-domains")
(#enc("ENC-11")). #exact("EXACT-28") defines the commitment bases and
dataset digest. The digest takes `EXACTMS5` for Schnorr or `LINKMSG2`
for §3.8 as its second argument.

= Security considerations <sec-col-security>

This section is non-normative.

The linkable method (@sec-col-link) makes no claim under #mreq("VCQ-STM-1"), #mreq("VCQ-STM-2") or #mreq("VCQ-STM-4").

All Schnorr premises and inferences are assumed (#mreq("VCQ-MTH-6")).
#cite("ZKSPARQL-SECURITY"), section “Columnar credentials”, defines CA2–CA7 and
states the classical and quantum verdict for each property. A classical opening ties
its outputs to a message signed by an admitted key (#rref("COL-25")). Against a
quantum adversary authenticity fails #cite("SHOR"). The salt hides a graph given `m`
alone, while digests and roots confirm guesses and some cells reveal terms. Only the
ML-DSA-44 issuer signature is post-quantum.

Sharing Schnorr keys across suites such as #cite("ZK-MERKLE-CRYPTOSUITE")
relies on domain separation and on P as a random oracle (RF-P2) #cite("ZKSPARQL-SECURITY").

= Privacy considerations <sec-col-privacy>

This section is non-normative.

Openings hide page lengths, group sizes and `n`. Revealed records keep salts
private (#mreq("VCQ-PRE-7")).

#tab((2fr,1.4fr,2fr,1.8fr),[Schnorr observations classified under #mreq("VCQ-MTH-11").],
  ([Observation],[Mode],[Carrier or source],[Classification]),
  [Suite, schema, capacities, page list, type digest],[All],[Request profile],[Request-determined],
  [Credential count],[All],[Method proof or record count],[Recurring unless fixed by request],
  [`credentialIndex`],[Revealed],[Record],[Function of count],
  [`m`],[Revealed],[`signedMessage`],[Recurring per credential],
  [Issuer signature],[Revealed],[`signatureValue`],[Recurring],
  [Verification method IRI],[Revealed],[`verificationMethod`],[Recurring unless one authorization entry],
  [Issuer IRI, key, controller],[Revealed, open issuers #mreq("VCQ-PRE-6")],[`issuer` and `verificationMethod` object],[Recurring],
  [Identity digest],[Revealed],[Issuer and verification method IRIs],[Function of both],
  [Graph, salt, signature, checks],[Revealed],[Credential and `proofValue`],[Recurring],
  [`m`, digests, roots, rows, codes, `n`],[Revealed],[Whole credential projection],[Recurring],
  [Holder's entry and mode selections],[All],[Presentation],[Recurring])

In §3.8 the extra disclosures are `m` and the issuer signature. Both are
stable per credential, so revealed presentations are linkable. Hidden unlinkability requires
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

The Schnorr vectors were computed with sparq `e1bba45cd` using `sparq-merkle-suite` operations
`columns::issue_for`, `columns::open`, `Opening::message`,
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
  [`"18"^^xsd:integer`],[3],[`000010000000000000000000000000004000000000000000f9ccd8a1c5080000` \ 18000000000000000000],
  [`"018"^^xsd:integer`],[3],[`010a9b782f2a7f67f1290bc4e2451b773b6c781cb033ae066f478c8d4aac63b0` \ 18000000000000000000],
  [`"1310.5"^^xsd:decimal`],[4],[`00001000000000000000000000000000c0000000000000470ad746ac656a0000` \ 1310500000000000000000],
  [`"7"^^xsd:decimal`],[10],[`0000100000000000000000000000000140000000000000006124fee993bc0000` \ 7000000000000000000],
  [`"1990-01-01"^^xsd:date`],[5],[`010c4fc744b4eb75863be90985df7bc0481f0208726085b3558cb2456f4c22c0` \ 19900101],
  [`"true"^^xsd:boolean`],[6],[`0106c0b7e31b76567e60984ed74f1e8730fb433824bf482f55554c2b1991ead0` \ 1],
  [`"Alex Example"`],[7],[`0000000000000000000000000000000001000211b4cc7910918f262371c4da66` \ 41967652464392859060104117672550],
  [`"Alex Examples"`],[8],[`010cd887f449b729be4b9c563fbd7ae0578de006832b6c7744a0f283464bdd70` \ 1],
  [`"1e2"^^xsd:double`],[9],[`010784350c6b26f8226c20c452073e0b129abe0fbc3e0fa0e431ba13b92b3b30` \ 0],
  [`"2026-01-01T00:00:00Z"`],[12],[`00000000000000000000000000000000020000000000000000000100000447ea` \ 9223373804080375808],
  [`"2026-01-01T00:00:00.5Z"`],[12],[`0000000000000000000000000000000002000000000000005f400100000447ea` \ 9223373804080376308],
  [`"-PT1H30M"`],[14],[`0000000000000000000000000000000003ffffffffffffffffffffffffffffa6` \ `r − 90`],
  [`"chat"@fr`],[`15 + pack("fr")`],[`00000067398000000000000000000001e1000321a4c475000000000000000000` \ 63512751217513957966766300725248])

The date-times and duration use `xsd:dateTime` and `xsd:dayTimeDuration`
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
type digest     6156ca3d184e761d8a3cf99a4bda33b0 dc1ec6eceab866d474a54e482f934e04
identity digest 2b088e1f70a4c7246ae167b457b9af68 437fd40213b0238a49993e87207b159b
header digest   d5ae1839e9dfc383ff55f5e113834d94 aebd9d83fd331c8591cf2c8f5009d1f7
graph digest    403d61972ce71ff27ad3abf868041275 627c2346563d655b14fcb34f0111889b
date digest     1307d4bb5216f4d1aa9b205d3b44a6afb7d0f39daa338bdd7a9d2dfc246a91d5
subject date    19900101
root_0 (k=8)    192e71c3c9d3e083d71b726aa5c6f542f5bdd5b019f5d6894b3ca40c168619bd
root_1 (k=0)    19890ede011fb0122d72491bafe597960fea68f92e8473993c8a97b20071254a
root_2 (k=0)    24e7921dc9f865ab993d66c6e1ad473f7334088eccb9b65ee38be2a7427a24af
root_3 (k=0)    0d24f74ae08376f20c0a0659ba8b2a45a72d6eea0a8d8bb87218265550c4c213
root_4 (k=0)    04aaf137db639dbd3d660c46ea1379c936a2a829a1e13fde53dd36c7a5eaed8a
root_5 (k=1)    17d17382d59f410e1632d48f43d6dea2317c5a12cf243aca7d37ed9cee695392
root_6 (k=0)    004a404f017040f54d3e870c1f44b0fa594a9fa51a2f2e0e599ec767c5dbf684
root_7 (k=0)    076ef583511c3a4ea398c555ddbacad5ea6ddf93dd5b20ebf317c4e8d1a54175
root_8 (k=0)    1e30b11ff17a220b089d53eb7b81fc55aaa3f387bdd9dbf3ad5b79a7b80084be
root_9 (k=0)    280d7a33bd36630edd5d837baf8574cde07c9592951a524ddf6e81da00e469f2
root_10 (k=0)   10582d8c7073999fb70f111ce197a4e27d7437782ea545578e3d32a6eb31bdba
t_validFrom     9223373804080375809
status digest   06c775de418e2ba72219dd7adcb419f6f587fd0174eeddb54cc9ca1894f8e45e
m               06d141f6ccd9e3039b14ac30b831a6d3486b184fca31ce187f67e5bc6c537b8a
signature       c1240ec631dcec1d4a304a361236a70da641b0fc9a658837799bd7b51ffabb28
                a2c5c320714ccf6297e906d81508cc1466c19e3c471b2f6e3ac012069596fb01
```

== A.3 Two birth dates and proof instants <sec-col-vec-two>

Add two triples to A.2 with unchanged salt, `created=1767225599999` and
`expires=1767225600001`. For `n=10`, dates occupy positions 2 and 3 and the subject date is 0.

```
<urn:driver> <https://licensing.example/vocab#ageOver18> "true"^^<http://www.w3.org/2001/XMLSchema#boolean> .
<urn:driver> <https://schema.org/birthDate> "2010-01-01"^^<http://www.w3.org/2001/XMLSchema#date> .

date digest     122c006fb4af7e54d889d5e7e84ace59ca82487182fd92d8e1f018583ef29663
root_0 (k=10)   14e75d834927d6a1fa0fbae3593b0c835be1a2c8740f27b8020fe8bd4a226310
t_created       9223373804080375808
t_expires       9223373804080375810
m               217d1f0a3af6e374adafc45c2fe7a9c51cdd89ab4685cabdc73bc508d7dc6cf7
```

== A.4 Predicate pages <sec-col-vec-pages>

Remove A.2's birth date and add the ten triples below.
Use 32 salt bytes of `0x01` and no proof instants (`n=17`). The subject date is 0.
Roots 5–10 equal those of A.2.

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
m               16f79f5510f68af0a20e89aa50f3b0aaa2e3dcf353cb1b519938cb3b3791e96e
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
root_0 (k=23)   0fb5b5de2d983b0ff8653fa4a2dc737903487dd76e3d18c05f73184db8518077
m               158b4bdf3c8234b68730238feb8496b92fc6f0bfcb5d7145a2effdb24b46b819
```

== A.6 Other schemas <sec-col-vec-schemas>

The A.2 credential with its salt gives the following values under each wide schema.
`date digest` and `root_0` agree for all five.

```
date digest        24c7fa605ecd77da8f63b8bcdd0db5cee5ff4346539779d247bd9fb12c5d14f0
root_0 (k=8)       14c2856643f001c876b4c275c00318dc8c840a030b6ac11c2dd29e3f13b24c5c
LICWIDE3 m         1a24cbf3a3da51e899b6dec5783aea2d93903a3baca30bda70a8fdcd9bd88c27
NUMERIC4 m         0f26680f6fe66a2edf9305968aea6e2827861a198a9c7133c093ec8cfebe6e33
INDEXED3 m         0ba2ac548078343135dc7c97f1d5000c706cbf7242fb686e1802ce6530c4bccb
TEXTMAP1 m         0b2b33e2d3759189a5acd975a28b09aa4fe0fda19ca03b66f5369305d65f4ecd
IRIPATH2 m         1831fd16d8e9e06d38eff1e31c325b7d7b4c773ed02863f98a1655306fe51248
```

The additional roots follow in order for `INDEXED3` (two), `TEXTMAP1` (twelve) and
`IRIPATH2` (three, where the name is no valid reference).

```
0852ac43fa0971d5733d9371adb7dcfe8af72d2b7a79a64b529118463e5463f6
1ef7c1e0dd732f7507e3f15bd5cabfe31d9d02bdf64d4c3c95ef87c180a9c85b

0a1981828dea8c8073e823f78a0148eb488707b08a688ccd3c80a1cc3758e748
11dd8ce7b63007804fc2ee5388e16f9fd63089ab53b354bc6d79d4ff0edc4d03
222e9bb2d7268555fa8889fd86d863bd5c7aff6ccb72f6815af673f41204e408
10cd9c95d2bfd5e6d0923f3c91cda96dd715cba7179480234e55b7b014016c3f
1162a569ce9c4cc43e4198f8c1066f9341ba5d41a5310ec5e525d4371fc734cc
0e01ffc46137288924b178e47db847d23db814706ca9b4b01d7488a7baab1e86
0f430ed7b2585ed26e8fee098e5bcf2509609057abfbcad09fb0ca4e00895a58
1f46bb518ead2f9de5bfa4bfba3b0be9ba3e8544d7aa1fa40becc8b2b15add44
0f6c11ea81a62face8ed6c1a2d3c43895fd1abb07b04072c6d1c905b68b2c90e
2de71f32a94835c3b8239baab3e1b855a4530441263ddf21c91acae09e74077a
23fb90af9282a5141cdc0bec4bc1c5f4bb2beb6007be1346626a7331909b3d83
26c30b93f62884b205fa85a7dbcd43d3bb3d83228b8c7dc1ae77f6ab963d85b6

0686f54da5f6c3e48dd11251042fc1d9d4862d7831235d56ae78d71e5faa2b76
0e6b763603bf6febd5a32280353282a6b9850b6387776cd470ae7fcc620341f1
26840d3e8632bf799d22928a6fbcd1188f4a18733aa117b872aa87aea33c62ed
```

Name view entries for further names `x`:

#table(columns:(auto,auto,auto,1fr),
  table.header([*`x`*],[*View*],[*Result*],[*Entry*]),
  [`1`],[3],[`1`],[`000088b7d6a531b7a01f6f90a574e645eb15c8f80baee370a53dc96bafd479b2`],
  [`1`],[4],[`true`],[`0000a32264fbc8cf1a4d6dbebc0a44d5f9e450cc9e2af798ce140938dbe67205`],
  [`007.50`],[5],[`7.5`],[`0000d2ec90dd4917886012f3d51f7087dd1e86b208e4501eb91f1b0e7e247154`],
  [`16777217`],[6],[`16777217`],[`00006f90110a9cebf3a1246b44fe1ea5cf308024863b36d46b4f0def0e17a748`],
  [`16777217.0`],[6],[`1.6777217E7`],[`0000615f910be8f35584a9fd8891bb5d28d66a382d0af2535a761ef0ea291b43`],
  [`16777217.0`],[7],[`1.6777216E7`],[`00006278a0155a76a267516f5050fe88e4d83f08248a68f1febdc38b2ef860ce`],
  [`1e2`],[6],[`1E2`],[`000062a8ae5566cf89e20d3e2d371f20588bb493521c38ae607d8511e70b4e8d`],
  [`0.00000015`],[6],[`1.5E-7`],[`0000006a59e306fbc5c09fd458bdbc6fb85b7c7e5b6349a6406c8524be8078ca`],
  [`-0.0`],[6],[`-0E0`],[`00003b32db1dc7347b78b0c917e5d32ee2d9578e84cdfe4d8a5e19ce978060de`],
  [`1e39`],[7],[`INF`],[`000026ce96426ecbe46d79b3e0391f4bba379fccd2dabb7f2439d7476ea6d251`],
  [`2026-01-01T00:00:00Z`],[8],[as `x`],[`0000d64238c3de10cc6176d64576ade61f2ed55cc3109ecb4d5b6c5b6db2e533`],
  [`urn:a`],[9],[as `x`],[`00003ceefaac295a16bebc36f2ddc59f3eaf84dc7ec0a9a1dc39d64f008d15bc`])

With the name `1e2` in A.2, `TEXTMAP1` gives

```
view 6 root     2d4bb43e399bdfa12a8b9cf7889393631741276e1aa0aef7488fbb5c5c511baf
view 7 root     23bc902c03922d392155fd5a9176f8a59eb770c014c603bd7013c38140d2a27a
m               154a4f49e7e5246595164ee34ae594cf7d320930b20142a1b20dc6b1e1b61fc4
```

== A.7 Comparison keys and references <sec-col-vec-keys>

Add two triples to A.2 and issue under `NUMERIC4` with the A.2 salt (`n=10`).
Only the first word of each key below is nonzero.

```
<urn:s0> <urn:payments:amount> "1250.00"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:s1> <urn:payments:amount> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .

subject keys    000075726e3a7330000000000000000000000000000000000000000000000000
                000075726e3a7331000000000000000000000000000000000000000000000000
quantity keys   000001313235302e303000000000000000000000000000000000000000000000
                0000020000000700000000000000000000000000000000000000000000000000
root_2 (k=2)    0fc5eab8dbff6c7637f58c1fe89c6c35ba12674f66b7d579ec09b99b57767588
m               2f25b37889ab24fb8795dab2183cd809a6da9459891e282a2820b9fa46f335a1
```

For `IRIPATH2`, the names `//other/a/../b` and `//other/b`, in this order, both have
selector 2 and the same suffix in every column.

```
suffix          0000a6fa3ac1e493383722f9d9d736233b959e30338ffef2530a1f3d845f4ca9
column 0 root   0b506425d3af40810303040349e1f86592f4bdfed14ccf8ee0ea73cc7303691d
column 1 root   258b7a0bf038bdcce020a022d8ae2cf2f6ba0b15b7ed03abeffe6b8ec312ff4e
column 2 root   029615ebc4c3ed5b4f02bbeb6cea9f3958636edca725efbfa09621ea82130edf
```

With the name `../d` in A.2, `IRIPATH2` has selector 7 in column 2. Under the BASE
`http://a.example/b/c?q` the result is `http://a.example/d`. The kept prefixes are
empty, `http:`, `http://a.example/b/c`, the BASE, `http://a.example`,
`http://a.example/b/` and `http://a.example/`.

```
column 0 root   07b3b6cbd92e5e0e2fa53991b48de6fe4497f16c47813d64dc30553685a926ec
column 1 root   11be261daa8b084d51755b36f94df0b3c5c6f7354a16cfa237e332372d8aba7a
column 2 root   1bb74ac7f29b06fda2d1dac33c6a3598605db2021777bec058f9a5b61d1849d2
m               27d28f15d8a652ec0cdca04069c37e8e8bffafcd71f6136297fcde63724ce22c
words 1, 4, 5, 7  0
word 2          0000426f4d54bdea51f8c2c3fe6c27e430d650c9d4a9ea86b6fee7ba388c168a
word 3          00005bf55c911553868020765ed89158a3dd3350cf0ac7a7ba2da9d8b42c6efe
word 6          00008f74061783f30f22542ec350203c17dd94ea9999481f2b45b0fb1be3af96
word 8          0000d84d2999c82ab53b15546b1866a37f72915103990e10faf56ed571044abb
```

== A.8 Released cells and linkable input <sec-col-vec-method>

These values follow #exact("EXACT-48"). `NUMERIC4` uses A.2 with the first triple of
A.7, and `TEXTMAP1` uses A.2. Let `U=10^18`.

#table(columns:(auto,auto,1fr),
  table.header([*Expression*],[*Result*],[*Released cell*]),
  [`?x * ?x`],[`1562500.0`],[`4, 1250U, 1250U`],
  [`?x * 2.5e0`],[`"3125"^^xsd:double`],[15, 1249999999999999886314, 1250000000000000113686],
  [`UCASE(?x)`],[`ALEX EXAMPLE`],[`000060035d7b707fae3135b0e255227255fad8ed46e71ec3942ff90065c6e392`],
  [`STRBEFORE(?x," ")`],[`Alex`],[`0b7f51931c2c7b3de659cdc3310e7973cfcdc0341103ecc97ea0c877c1bc0b80`])

The linkable input uses the graph and salt of A.2, an Ed25519 key with 32 seed bytes
of `0x01` and the request of #exact("EXACT-41") Appendix A in mode `revealed`.

```
key halves      16e9b30888bc33301c2f6ecbdd17e566 1dcd2ddca6a7c11ba82477962b1e5b86
m               05878319fd82ff0b595b39a978b8852adcf36084f7756e05cb334d3cf326160c
signature       5e286099a85bcf67f48cca186c4fed962e31224b4afc99214bcad2fc88d1eb57
                9601edd013ffe4caf25d5c26b9da77814f90fdea3c6671505ac952ad3588ca03
Ctx             62bfe799e980a3ead4a5f75f215985e07ab44301656bdef4715fa54fd2bb5600
replaced Ctx    99a069eb652656258122bf71a129e8d23b4bccafdb463aeb951179f5dcebaeb4
auth_0          2d2aa9308c5d9007c4ab752119ea9865ae3f9285088bb5a1bf7c1dcda1bdb690
k               385b7865580fd09f3080ede6d2699166d88adfcc80cf52472c3042bf69a16711
b               07ebef378cf9e481f3114a27666cdbc1d6b921d4d8c613654faebbf56dfe6a2c
```

#cite("ZKSPARQL-IMPL") tracks repository tests and planned vectors.

= Appendix B. Requirement index <sec-col-req-index>

#tab((auto,1fr),[Active requirements by class. For V and H, #rref("COL-37") and #rref("COL-42") cover import only. For O, #rref("COL-9") covers encoded request terms, #rref("COL-12") date column reads and #rref("COL-14") status checks.],
  ([Class],[Requirements]),
  [D],[#rref("COL-1"), #rref("COL-4")–#rref("COL-6"), #rref("COL-8")],
  [I],[#rref("COL-1")–#rref("COL-21"), #rref("COL-32"), #rref("COL-34"), #rref("COL-37"), #rref("COL-39"), #rref("COL-40"), #rref("COL-42"), #rref("COL-43"), #rref("COL-48")–#rref("COL-52")],
  [V],[#rref("COL-1"), #rref("COL-2"), #rref("COL-4")–#rref("COL-17"), #rref("COL-19"), #rref("COL-20"), #rref("COL-22")–#rref("COL-24"), #rref("COL-32"), #rref("COL-34"), #rref("COL-37"), #rref("COL-39"), #rref("COL-40"), #rref("COL-42")–#rref("COL-44"), #rref("COL-46")–#rref("COL-52")],
  [H],[#rref("COL-1"), #rref("COL-33"), #rref("COL-37"), #rref("COL-39")–#rref("COL-42"), #rref("COL-44")–#rref("COL-46")],
  [O],[#rref("COL-1"), #rref("COL-2"), #rref("COL-7"), #rref("COL-9"), #rref("COL-11"), #rref("COL-12"), #rref("COL-14"), #rref("COL-16"), #rref("COL-17"), #rref("COL-25")–#rref("COL-32"), #rref("COL-35")–#rref("COL-37"), #rref("COL-41"), #rref("COL-43"), #rref("COL-47"), #rref("COL-49")–#rref("COL-53")],
  [M],[#rref("COL-1"), #rref("COL-29"), #rref("COL-30"), #rref("COL-36"), #rref("COL-38")])

= Appendix C. Revision history <sec-col-revisions>

This section is non-normative.

#table(columns:(auto,1fr),
  table.header([*Suite*],[*Change*]),
  [`schnorr-poseidon2-columns-v2`],[Replaced v1 and added #rref("COL-39")–#rref("COL-47").],
  [`schnorr-poseidon2-columns-v3`],[Replaces v2. Adds pages 5–10, the subject date, five schemas and #rref("COL-48")–#rref("COL-53"). Changes numeric and date-time identities, the message label and the native suites.])

Credentials issued under an earlier suite need reissue.
`urn:sparq:vcq:method:exact-g16-linkable:compact:v3` replaces
`urn:sparq:vcq:method:exact-g16-linkable:compact:v2`, which is reserved and defined by
this document at commit `3814be124c271c41cb33ac539ebf4fdb53679ad3`.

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
  ("RFC3986", [Berners-Lee, T.; Fielding, R.; Masinter, L. #emph[Uniform Resource Identifier
    (URI): Generic Syntax]. RFC 3986, IETF, January 2005. https://www.rfc-editor.org/rfc/rfc3986.]),
  ("RFC3987", [Duerst, M.; Suignard, M. #emph[Internationalized Resource Identifiers (IRIs)].
    RFC 3987, IETF, January 2005. https://www.rfc-editor.org/rfc/rfc3987.]),
  ("SHACL", [Knublauch, H.; Kontokostas, D. (eds). #emph[Shapes Constraint Language
    (SHACL)]. W3C Recommendation, 20 July 2017. https://www.w3.org/TR/2017/REC-shacl-20170720/.]),
  ("UNICODE17", [The Unicode Consortium. #emph[The Unicode Standard, Version 17.0.0].
    September 2025. https://www.unicode.org/versions/Unicode17.0.0/.]),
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
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-signature-algorithms`, #link("../zk-signature-algorithms/").]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-term-encodings`, #link("../zk-term-encodings/").]),
  ("ZKSPARQL-EXACT-METHOD", [The sparq project. #emph[Exact Proof Method for SPARQL Query
    Answers]. Unofficial draft. Published on this site as `zksparql-exact-method`,
    #link("../zksparql-exact-method/").]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this site as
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
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-merkle-cryptosuite`, #link("../zk-merkle-cryptosuite/").]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 24 December 2026. Published on this
    site as `zksparql-implementation-report`,
    #link("../zksparql-implementation-report/").]),
))
