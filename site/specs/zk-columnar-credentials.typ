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

#spec-head()

#intro-section("abstract", "Abstract")[
  A #dfn[columnar credential] is an RDF verifiable credential secured by one
  `schnorr-poseidon2-columns-v2` Data Integrity proof. The issuer signs a
  salted, fixed projection of the credential's graph (§3.3) and issues the
  credential alongside one under another profile. SPARQL proofs authenticate
  selected pages of triples (§2.5), dates (§2.6) and check fields (§2.8)
  against the signature. Section 3.8 adds PROVISIONAL native signatures.
]

#sotd()

This research prototype has had no external security audit. It depends on
four drafts — #cite("ZKSPARQL-ANSWERS") (“main”) for `vcq:Columns`, modes
and premises, #cite("ZK-TERM-ENCODINGS") (“ENC”) for keys, Poseidon2 and
labels, #cite("ZK-SIGNATURE-ALGORITHMS") (“SIG”) for signatures, and
#cite("ZKSPARQL-EXACT-METHOD") for the commitment bases.
#cite("RDF12-CONCEPTS") is a Candidate Recommendation.

#show figure.where(kind:table): set block(breakable:true)
#show table: set text(size:9pt)
#show raw.where(block:true): set block(breakable:false)
#set table(inset:4pt,stroke:0.35pt)
#let tab(cols,title,head,..cells)=figure(
  table(columns:cols,table.header(..head.map(strong)),..cells),
  caption:title)

= Introduction <sec-col-intro>

This section is non-normative. Subsections 1.1–1.3 are normative.
The `vcq:Columns` issuance profile signs RDF with `whole` coverage.
Issuer policy (#msec("sec-issuer-auth")) admits the signing key.

#tab((1fr,4fr),[Schnorr calls in main],([Role],[Operation]),
  [Issuer],[Create Proof],
  [Holder service],[Verify Proof during Obtain Credential Graph #msec("sec-profile-columns"), then #rref("COL-33")],
  [Proof method],[Column opening (§3.7) in hidden and revealed modes],
  [Verifier],[Revealed — Signature Verification on `signedMessage` and `signatureValue` in Check Revealed Signature Records #msec("sec-alg-records"). Disclosed — Verify Proof via Obtain Credential Graph #mreq("VCQ-MOD-3").])

== Terminology <sec-col-terminology>

#cite("VC-DATA-MODEL-2.0") defines verifiable credential (credential), issuer,
holder and verifier. #cite("VC-DATA-INTEGRITY") defines data integrity proof,
cryptosuite, proof options, verification method and unsecured and secured data
documents. #cite("CID") defines Multikey. #cite("RDF12-CONCEPTS") defines triples, quads,
IRIs, literals, blank nodes, lexical forms, datatypes, language tags,
triple terms and base direction. #cite("RDF-CANON") defines canonical
N-Quads and #cite("SHACL") defines shapes graphs, data graphs, focus nodes
and validation reports. Main defines issuance profile, issuer proof, signed message,
proof method, method proof, witness, holder service, credential graph,
credential root, credential check and shape (#msec("sec-terminology"), #msec("sec-conversion")), context
loader (#msec("sec-issuance-model")) and the hidden, revealed and disclosed
modes (#msec("sec-modes")).

#esec("sec-enc-poseidon") defines the field order `r`, Poseidon2 `P` and
32-byte field encoding `fieldBytes`. Read the first and last 16 bytes of a 32-byte digest
or salt `x` as unsigned big-endian integers `x_hi` and `x_lo`, respectively.
#esec("sec-enc-keys") defines comparison key, key class, extended key profile
and legacy timezone reading. A #dfn[column key] is a literal's comparison key
under that profile and reading (#enc("ENC-4")), as in
`schnorr-poseidon2-merkle-2026` #cite("ZK-MERKLE-CRYPTOSUITE").
SIG defines Baby Jubjub Schnorr, subgroup order `L`, signature bytes
and Multikey encoding.

`||` concatenates bytes. `u8(x)` and `u64(x)` encode unsigned big-endian
integers in one and eight bytes. Define `frame(b)=u64(byteLength(b))||b`.
Positions start at zero. ENC #esec("tab-domains") assigns the domain labels used in this specification (#enc("ENC-11")).
Prefixes follow #msec("sec-terminology") plus `status:` for
`https://www.w3.org/ns/credentials/status#` and `schema:` for `https://schema.org/`.

== Conformance <sec-col-conformance>

This #cite("VC-DATA-INTEGRITY") §3 cryptosuite specification is normative
except for the abstract, status, diagrams, examples, notes and sections
marked non-normative. The keywords MUST and MUST NOT have their BCP 14
meanings only in uppercase (#cite("RFC2119"), #cite("RFC8174")).
Each bracketed requirement identifier applies to every sentence, step,
formula and table up to the next requirement identifier or heading.
#rref("COL-19") also covers Transformation (§3.2) and Projection (§3.3).

#tab((auto,5fr,4fr),[Product classes],([Class],[Product],[Counterexample (informative)]),
  [D],[Columnar credential, a secured document satisfying §§2.1–2.2],[Includes `challenge` #rref("COL-5")],
  [I],[Issuing processor implementing Create Proof],[Signs 65 triples #rref("COL-8")],
  [V],[Verifying processor implementing Verify Proof and Signature Verification],[Accepts 95 proof bytes #rref("COL-6")],
  [H],[Holder service for columnar credentials],[Pairs different issuers #rref("COL-33")],
  [O],[#dfn[Column opening], a method component authenticating one credential's data against its signed message],[Attributes a birth date to the credential subject from dates alone #rref("COL-36")],
  [M],[Method specification defining such an opening],[Omits the access plan #rref("COL-30")])

A slash separates classes that each have the stated duty. A product conforms
when it satisfies all the requirements assigned to its class in Table 12.

#rid("COL-1") Each conformance claim MUST name the class and column schema (§1.3) used or
implemented and, for I/V, the #rref("COL-20") limits.

== Identifiers <sec-col-registry>

A #dfn[column schema] fixes a query-independent layout (Table 3). Read the
eight ASCII bytes of its identifier as an unsigned big-endian integer `schema`.
A capacity is the maximum number of triples in a credential or rows in a
page (§2.3).

#rid("COL-2") I/V MUST process `schnorr-poseidon2-columns-v2` proofs using
§§3.1–3.6. The schema identifier fixes the ordered page list
and capacities without a separate page-list hash.
I/V/O MUST NOT use an unlisted schema or change the cell encoding (§2.4),
page list, digests, message layout or challenge under this cryptosuite
identifier. Any such change requires a new cryptosuite identifier.

#tab((auto,3fr,2fr,auto,2fr),[Closed schema registry. Page predicates use the prefix `urn:payments:`.],
  ([Identifier],[Credential type],[Date predicate],[Capacity],[Pages 1–4 (capacity)]),
  [`LICENCE2`],[`https://licensing.example/vocab#DrivingLicence`],[`schema:birthDate`],[64],
  [`account` (8), `amount` (8), `returned` (8), `category` (16)])

= Data model <sec-col-data>

== Companion credential <sec-col-companion>

A #dfn[base credential] is a credential that the issuer of a columnar
credential issued under another issuance profile. Transformation (§3.2)
supplies the columnar credential's graph. The two credentials are
#dfn[companions] when their issuer IRIs are equal and the canonical N-Quads
of their graphs are byte-identical (RDFC-1.0 #cite("RDF-CANON") with
SHA-256 #cite("FIPS180-4"), #mreq("VCQ-DAT-5")).

#rid("COL-3") I MUST issue only a base credential's unsecured document
with this suite's single proof added, yielding its companion.

#rid("COL-33") H MUST recognize companions only after Verify Proof returns
`verified=true` for the columnar credential, Obtain Credential Graph
(#mreq("VCQ-ISS-1")) returns the base graph and issuer record, the issuer
IRIs match and the projected graph digest (§2.9) equals SHA-256 of the base
graph's canonical N-Quads.

#rid("COL-4") D MUST pass Check Shapes with its graph, proof and document
`@context`. I/V MUST run it as prescribed using the SHACL graph
`https://w3id.org/sparq/vcq/columns-shapes`.
`vcqsh:ColumnsCredentialShape` and `vcqsh:ColumnsDateShape` require one
`rdf:type cred:VerifiableCredential` root bearing the schema type, exactly
one `cred:issuer` triple (root to IRI), one or more nonliteral root
`cred:credentialSubject` values and no `vcq:verifiedIssuer` predicate.
Shapes govern proof closure, dates, validity and status structure.
Algorithms govern sizes, canonical form and cryptography.

Check Shapes takes `credentialGraph` and optionally `proof` with the document's
`@context`. It returns nothing or raises the caller's error.

+ If `proof` is supplied, add the document's `@context` to it and apply
  steps 2–3 of Convert Payload (#msec("sec-conversion")) to the resulting map
  to obtain the proof graph. Require exactly one node of type
  `sec:DataIntegrityProof` in that graph. Rename the proof graph's blank
  nodes to keep them distinct from those of `credentialGraph`, then merge
  the two graphs.
+ Validate the resulting graph without inference (#cite("SHACL") §§3.4, 3.6).
  Require completion without failure and `sh:conforms` true. Without `proof`,
  the closed shape `vcqsh:ColumnsProofShape` has a focus node only if
  `credentialGraph` types a node `sec:DataIntegrityProof`. Validation then fails.

== Proof representation <sec-col-proof>

#rid("COL-5") The single issuer proof MUST be a JSON map containing exactly
`type=DataIntegrityProof`, `cryptosuite=schnorr-poseidon2-columns-v2`,
an absolute IRI `verificationMethod`, `proofPurpose=assertionMethod`,
`proofValue` and optional `created` and `expires` (#cite("VC-DATA-INTEGRITY") §2.1).
Each time that is present MUST be in the lexical space of `xsd:dateTimeStamp`
(#cite("XMLSCHEMA11-2")) and, read as `xsd:dateTime`, have a column key
of class `0x03` (#enc("ENC-3"), at most three fractional digits).
To obtain the instant in signed milliseconds since `1970-01-01T00:00:00Z`,
read the first eight payload bytes of that key as an unsigned big-endian
integer and subtract `2^63`.

#rid("COL-6") `proofValue` MUST encode 96 bytes in base58-btc multibase
(#cite("CID") §2.4), with 64 #sig("SIG-2") signature bytes `compressed(R)||s`
followed by 32 bytes of issuance salt. V MUST refuse every other length.

#rid("COL-7") I/V/O MUST accept only Multikey methods whose `publicKeyMultibase`
encodes a prime-order Baby Jubjub key passing #sig("SIG-6")
(#ssec("sec-sig-keys")).

== Column schema <sec-col-schema>

A #dfn[page] contains a fixed number of rows (§2.5). Page 0 has the schema
capacity and holds all triples. For `i≥1`, page `i` holds every triple whose
predicate is the `i`-th page predicate in Table 3, in the order of page 0.
`n` counts distinct canonical quads.

#rid("COL-8") D MUST match exactly one Table 3 schema by root type, with
`n` ≤ schema capacity and each listed predicate's triple count ≤ its page
capacity. I MUST refuse violations.

== Cells <sec-col-cells>

A #dfn[cell] encodes one term as three field elements, its identity, family
`F` and value `V`. Joins and term equality use the identity. A reversible
identity alone determines the term. The family determines how to interpret
`V` for comparison and arithmetic.

#rid("COL-9") I/V MUST apply Table 4 to every term. O MUST apply it to each
request term it encodes. First reject triple terms and literals with
base direction (#enc("ENC-2")). Take the first match. The digits and signs
in Table 4 are ASCII characters. Represent a negative value `V` by the field
element `r−abs(V)`. Use the reversible identity when available. Otherwise,
use `2^248+16h`. For a term `t` in canonical N-Quads syntax, `h` is the
unsigned big-endian integer formed by the first 30 bytes of
`SHA-256("EXACTTM1"||frame(t))`.

Lengths count UTF-8 bytes. For a string `s` of at most 12 bytes,
`pack(s)=Σ(i=0..11) c_i·512^(11−i)`. Each `c_i` equals byte `i` plus one
or zero beyond the end of `s`.
`datecode` reads `YYYY-MM-DD` as decimal `YYYYMMDD` for any predicate.
For numeric value `v`, `B` means `abs(v)·10^18<2^109`.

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
`z=0,1,2,3` for absent, `Z`, `+`, `-` respectively.
Offset hours `oh` and minutes `om` are zero for absent suffix or `Z`.

#rid("COL-39") If the credential graph contains a family 9 literal whose
datatype IRI starts with the XML Schema (XSD) namespace
`http://www.w3.org/2001/XMLSchema#`, I MUST
refuse issuance and V/H MUST refuse import. Verify Proof returns failure.
Examples include unsupported XSD datatypes and `xsd:dateTime` with
fractional seconds. Family 9 remains available outside that namespace (#rref("COL-40")).

#note[Comparison support never depends on opaque private XSD values.
Reissue earlier companions and regenerate setup artifacts for the exact profile
`algebra-64-bn254-v5`.
Encodings of admitted terms remain byte-identical.]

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
Place the rows in canonical N-Quads line order. Fill the page to its
capacity with all-zero rows.

#rid("COL-11") Page `i` with `k` triples and capacity `c` MUST have root
`P(EXACTTB2,i,k,row_0,…,row_(c−1))` with rows flattened in order.

== Date column <sec-col-date>

#rid("COL-12") Objects of the date predicate MUST have family 5.
The #dfn[date column] has one code per page-0 position (`c` codes for
capacity `c`). If `j<n` and row `j` has the date predicate, `code_j` is the
object's `datecode`. Elsewhere, including beyond capacity, it is zero.
Pack seven codes per word, highest bits first, using
`w_i=Σ(k=0..6) code_(7i+k)·2^(32(6−k))`.
The date digest is `P(EXACTBD1,w_0,…,w_(ceil(c/7)−1))`
(64 positions, ten words).

== What the columns bind <sec-col-binding>

The signature asserts that the signed values equal the Projection (§3.3)
of the credential graph. Cells encode terms, rows encode whole triples,
predicate pages cover complete predicate partitions and check fields (§2.8)
encode root and proof data. The date column covers every subject.
A nonzero code binds date, position and predicate without identifying
the triple's subject or the credential subject #cite("ZKSPARQL-SECURITY").

#rid("COL-36") When O reads the date column, it MUST also read page 0
unless all three conditions hold.

+ The codes alone determine the answer for each credential.
+ Exactly one triple pattern in the query uses the date predicate.
+ Its subject is a variable that occurs in no other pattern and in no
  expression or projection.

For a named, constrained or joined subject (including a
`cred:credentialSubject` object), O MUST read page 0 and evaluate its
rows using family 5 values, or the method MUST refuse the query.
M MUST justify why each plan's pages and fields suffice to answer the query
(#mreq("VCQ-DAT-4")).

== Check fields <sec-col-checks>

#rid("COL-13") I/V MUST derive the #dfn[check fields] (four time codes, the
holder key and the status entries) from the graph and proof options for the
credential checks in #msec("sec-credential-checks"). Projection fails if
any required condition below is unmet.

+ For each of `cred:validFrom` and `cred:validUntil`, the root has at most
  one value. Each value is a whole-second `xsd:dateTime` of family 12 matching
  the lexical pattern of `vcqsh:ColumnsCredentialShape`.
  The #dfn[time code] for each validity or #rref("COL-5") proof instant `t`
  is `t+2^63+1`, or zero if absent. Decode nonzero codes by subtracting `2^63+1`.
+ Extract the holder key `(h_x,h_y)` exactly when the root's sole
  `cred:credentialSubject` has exactly one `cred:confidenceMethod` typed
  `sec:Multikey` with exactly one `sec:publicKeyMultibase`, a
  `sec:multibase` literal that canonically encodes a Baby Jubjub key
  passing #sig("SIG-6") (#ssec("sec-sig-keys")). Otherwise the credential
  is a bearer credential. Encode the absent holder key as `(0,0)`.
+ Require at most four root `cred:credentialStatus` values, each matching
  `vcqsh:ColumnsStatusEntryShape`. In canonical triple order, encode each
  as the #dfn[status entry] `(u_hi,u_lo,purpose,index)`.
  Set `u=SHA-256("EXACTUR1"||url)`, where `url` is the UTF-8 encoding of
  the `status:statusListCredential` IRI (HTTP or HTTPS, nonempty host
  without `@`). Encode `revocation` as 1, `suspension` as 2 and the index
  as an unsigned integer below `2^32`. Exact status snapshots cover 1–`2^20` bits.

#rid("COL-14") For `k` entries the status digest MUST equal
`P(EXACTSE1,k,e_0,…,e_3)`. Each `e_i` supplies the four elements of entry
`i` or four zeros for an unused slot.

#tab((5fr,1.2fr,1.5fr),[Acceptance of `status:statusSize` at issuance and under #mreq("VCQ-CHK-4"). The #rref("COL-13") entries omit it. The #cite("VC-DATA-MODEL-2.0") context emits the last spelling for explicit sizes, preventing issuance.],
  ([`status:statusSize`],[Issuance],[#mreq("VCQ-CHK-4")]),
  [Absent],[Accepted],[Accepted],
  [`"1"^^<http://www.w3.org/2001/XMLSchema#integer>`],[Accepted],[Accepted],
  [`"1"^^<http://www.w3.org/2001/XMLSchema#nonNegativeInteger>`],[Refused #rref("COL-39")],[Refused],
  [`"1"^^<https://www.w3.org/2001/XMLSchema#integer>`],[Refused],[Accepted])

#rid("COL-37") For #mreq("VCQ-CHK-4"), O MUST recompute the #rref("COL-14")
digest from read entries, read page 0 and require every `status:statusSize`
object's identity to equal `2^110+10^18` (`"1"^^xsd:integer`).
The method MUST refuse requests with `statusPolicy` unless O does all three.

== Digests and signed message <sec-col-message>

#rid("COL-15") I/V MUST compute these SHA-256 digests.
Encode `suite` (the cryptosuite identifier), `config` (`assertionMethod/checked-envelope`),
`credentialType` (the credential type IRI), `issuer` (the issuer IRI) and
`vm` (`verificationMethod`) as raw UTF-8. Let `doc` be the canonical N-Quads
from Transformation (§3.2). Write `root` (the credential root) and each
`term` in the canonical term syntax of `doc`.

For `residual`, visit the lines of `doc` in order and skip each line whose
predicate is the date predicate. For each remaining line, use its original
position `j` in `doc` and strip the final space, full stop and line feed to
obtain `line_j`. For `header`, the `term` sequence contains every distinct
subject, predicate and object of `doc` once, in increasing byte order.

```
type=SHA-256("EXACTTY1"||u64(schema)||frame(credentialType))
identity=SHA-256("EXACTID1"||frame(issuer)||frame(vm))
graph=SHA-256(doc)
residual=SHA-256("EXACTRS1"||u8(j)||frame(line_j)||…)
header=SHA-256("EXACTHD1"||frame(suite)||type||frame(config)
               ||frame(root)||graph||residual||frame(term)||…)
```

#rid("COL-16") The signed message MUST be the field element `m` with
28 arguments including the issuer key `(A_x,A_y)`. The #dfn[message bytes] used in external
calls are the 32-byte encoding of `m`.

```
m=P(EXACTMS4,schema,type_hi,type_lo,identity_hi,identity_lo,
    A_x,A_y,salt_hi,salt_lo,header_hi,header_lo,n,date digest,
    graph_hi,graph_lo,t_validFrom,t_validUntil,t_created,t_expires,
    h_x,h_y,status digest,root_0,root_1,root_2,root_3,root_4)
```

#rid("COL-17") Signing and verification MUST follow #sig("SIG-1")
Schnorr rules on `m` with nonce domain `EXACTSN1` and challenge
`P(EXACTSC1,R_x,R_y,A_x,A_y,m) mod L`.

#rid("COL-18") I MUST sample a fresh issuance salt uniformly from all 32-byte strings
with a cryptographically secure generator and use it for one credential only.

= Algorithms <sec-col-algorithms>

Native suites (§3.8) share §§2.3–2.8, Projection and column opening (#cite("ZKSPARQL-IMPL")).

#rid("COL-19") I/V MUST produce only the prescribed result or error for the
given inputs, loader and #rref("COL-20") limits. The #dfn[instance loader]
is a context loader that returns fixed copies of contexts and retrieves
nothing. For `vcq:Columns`, use the loader in #msec("sec-issuance-model")
with its digest check for each copy.
If a required condition fails or a limit is exceeded, terminate the
algorithm with its named error (#cite("VC-DATA-INTEGRITY") §4.7).
A caller propagates a callee's error unless its own algorithm says otherwise.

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

Transformation takes the map `unsecuredDocument` without `proof` and proof
options `options`. Failure raises `PROOF_TRANSFORMATION_ERROR`.

+ Require `options.type=DataIntegrityProof` and `options.cryptosuite` equal to this suite's identifier.
+ Run Convert Payload (#msec("sec-conversion")) steps 1–6 on
  `unsecuredDocument` with `whole` coverage and the instance loader,
  obtaining `credentialGraph` with lowercase language tags.
+ Require #enc("ENC-2") for each quad.
+ Canonicalize `credentialGraph` by RDFC-1.0 with SHA-256 into canonical
  N-Quads `doc` (#cite("RDF-CANON") Appendix A). Require `doc` to be at
  most 65,536 bytes.
+ Return `doc,credentialGraph`.

#rid("COL-20") I/V MUST set and declare limits on context count and total
size, document member and element counts, and Hash N-Degree Quads calls
and attempted permutations.

== Projection <sec-col-projection>

Projection takes `doc,credentialGraph,options` and uses the caller's error.

+ Require every quad of `doc` to be in the default graph. Determine the
  schema and `n` from `credentialGraph` and `doc`. Require the credential to
  satisfy #rref("COL-8").
+ Compute each term's cell (#rref("COL-9")) and require the graph to pass
  #rref("COL-39") and #rref("COL-40"). Compute the rows, the page roots, the date column and
  its digest, the check fields using the instants from `options`, then the
  status digest (#rref("COL-10")–#rref("COL-14")).
+ Compute the #rref("COL-15") digests. Return them with `n` and the
  outputs of step 2 except the standalone cells.

== Create Proof <sec-col-create>

#rid("COL-21") I MUST create a proof from `unsecuredDocument` and `options`.
Propagate `PROOF_TRANSFORMATION_ERROR` from Transformation. Every other
failure raises `PROOF_GENERATION_ERROR`.

+ Require `options` to contain exactly the members specified by
  #rref("COL-5") other than `proofValue`.
+ Obtain `keyPair` for `options.verificationMethod`. Require that it contains
  a private key and that its public key satisfies #rref("COL-7").
+ Transform both inputs into `doc,credentialGraph`.
  Run Check Shapes on `credentialGraph`.
+ Run Projection on `doc,credentialGraph,options`.
+ Require the random source to supply a fresh issuance salt `salt`
  (#rref("COL-18")).
+ Compute `m` (#rref("COL-16")) and sign it (#rref("COL-17")).
+ Copy `options` to `proof`, adding `proofValue` from the signature and salt
  (#rref("COL-6")). Run Check Shapes on `credentialGraph,proof` and
  `unsecuredDocument`'s `@context`.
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
+ Transform `unsecuredDocument,proofOptions` into `doc,credentialGraph`.
+ Run Check Shapes on `credentialGraph,proof` and `unsecuredDocument`'s `@context`.
+ Run Projection on `doc,credentialGraph,proofOptions`.
+ Compute the message bytes `message` from the projection, `salt` and
  `publicKey` (#rref("COL-16")). Require Signature Verification on
  `message,signature,publicKey` to return true.
+ Return `(true,unsecuredDocument,message,signature)`.

#rid("COL-23") V MUST finish steps 4–6 before step 7.

== Signature Verification <sec-col-verification>

#rid("COL-24") For arbitrary byte strings V MUST return true exactly when
`message` encodes unsigned big-endian `m<r` in 32 bytes, `signature`
decodes under #sig("SIG-2") in 64 bytes, the public key passes
#rref("COL-7") and #rref("COL-17") accepts `m`. Return false on any failure.

== Column opening <sec-col-opening>

In a method proof, “require” excludes witnesses that violate the condition.
A #dfn[read page] is a page whose rows O hashes. An #dfn[opaque input] is
one that O accepts without checking how it was derived. Recomputing roots
or digests authenticates rows, codes or entries.

#rid("COL-35") O MUST fill each `m` position with its Table 6 input or recomputation.
The rest of the method proof MUST use only the authenticated outputs
(rows of read pages, codes of the read column, `n`, time codes, the holder
key, read entries, the graph digest, the authorization entry or issuer
record and, in revealed mode, `m`).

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
Bind the issuer key and the #rref("COL-15") identity digest of the issuer and
verification method IRIs to one source. For a trust-list reference or listed keys
(#mreq("VCQ-AUT-1"), #mreq("VCQ-AUT-3")), use one authorization entry
requiring `vcq:Columns`. For open issuers (#mreq("VCQ-AUT-4")), use that
credential's proof-bound issuer record. Use the same issuer IRI for the
issuer graph (#mreq("VCQ-DAT-3")) and #rref("COL-31").
In hidden mode O MUST check the #rref("COL-17") signature on `m` under the
bound key. For revealed Schnorr signatures O MUST bind the corresponding
`credentialIndex` record's `signedMessage` and verification method to
the message bytes and that source (#mreq("VCQ-MOD-2")).

#rid("COL-26") O MUST take every row of each read page, including padding.
Require the live rows (those with a nonzero subject identity) to form a
prefix followed by all-zero rows. Recompute the #rref("COL-11") root with
`k` equal to the number of live rows. Require `k=n` on page 0.

#rid("COL-27") When O reads the date column, it MUST take one code for
every position up to the page capacity, including padding.
Require every nonzero code to occur before position `n` and represent a
valid proleptic Gregorian `YYYYMMDD` with year 1–9999. Recompute the
#rref("COL-12") digest.

#rid("COL-28") O combining rows across credentials MUST hash signed rows
before adding `j+1` to every blank-node identity in credential slot `j`
(#enc("ENC-8")). O MUST NOT admit more than 15 slots.

#rid("COL-29") O MUST use the identities after the #rref("COL-28") slot
addition (scoped identities) for term equality (#enc("ENC-8")) and read
values only as Table 7 permits. When a #mreq("VCQ-ANS-7") value comparison
relies on identity alone, term equality and value equality must coincide
for the operands. Otherwise the method MUST refuse the comparison and M
MUST list the case under #mreq("VCQ-ANS-6"). Compare and add families
3, 4 and 10 as signed integers `v·10^18`. Computed results satisfy `B`.
Test `x<y` by `x−y+2^110<2^110`.

#tab((1.5fr,2.3fr,2.8fr),[Permitted operations],([Operation],[Value families],[Identity alone]),
  [Term equality, joins, `DISTINCT`],[None],[Always],
  [`=`, `!=`],[Compare within `{3,4,10}`, `{5}`, `{6}`, `{7}`, `{12,13}` or each packed language family. Across families 12 and 13, comparisons with `abs(V_1−V_2)≤50,400,000` milliseconds are indeterminate.],[IRIs, blank nodes, operands of different kinds, pairs of `xsd:string` or language-tagged literals. For unrecognized datatypes, identical terms compare equal and other comparisons yield an error.],
  [`<,>,<=,>=`],[As for `=`],[Never],
  [Exact `ORDER BY`],[`(3,4,10)<6<(12,13)<5<7`, then packed language families. Local times precede zoned ties.],[Projected identities break slice ties.],
  [Arithmetic],[3, 4 and 10],[Never],
  [Effective Boolean value],[3, 4, 6, 7 and 10. Family 8 is always true.],[Never])

Family 9 supports only identity even when #mreq("VCQ-ANS-7") recognizes
the datatype (`xsd:double` or `xsd:int` in request terms). Family 14 uses
its value only for reversibility. #mreq("VCQ-ANS-7") treats
`xsd:dayTimeDuration` as unrecognized.

#rid("COL-30") In hidden mode O MUST NOT expose `m`, its inputs, the signature,
rows, cells, date codes, entries, check fields or anything derived from
them beyond what the request, the result and acceptance of the presentation
imply (#mreq("VCQ-MOD-1")). For revealed Schnorr signatures O MUST expose only `m` in the
#mreq("VCQ-PRE-5") record. For each admitted query M MUST specify an access
plan (pages, date column and check fields read) determined by the request alone.

#rid("COL-31") O combining credentials MUST exclude pairs matching in
both issuer IRI and graph digest.

CA1 is the assumption that the issuer derived every projected value
by applying Projection (§3.3) to the graph it signs #cite("ZKSPARQL-SECURITY").

#rid("COL-38") M MUST specify how the opening tests issuer IRI equality for
#rref("COL-31"). M MUST state that statement S1 (#msec("sec-statement"))
holds only under CA1 where it relies on graph digest comparison
(#mreq("VCQ-DAT-5")).

#rid("COL-41") For exact holder binding H MUST sign and O MUST verify
`P(EXACTHL1,requestDigest_hi,requestDigest_lo)` once per distinct in-scope
key using #rref("COL-17") with `EXACTHN1` and `EXACTHC1`.

== PROVISIONAL revealed signature suites <sec-col-link>

#rid("COL-42") I/V/H MUST use native companions with canonical default-graph
N-Quads, a method IRI, a typed public key (`rawKey`), a secret #rref("COL-18")
salt, optional proof instants and a signature. Check canonical form,
repeat Projection and verify the signature before import.

#table(columns:(auto,1fr,auto),
  table.header([*Suite*],[*Verification*],[*Public key/signature bytes*]),
  [`ed25519-columns-link-v2`],[#link("https://docs.rs/ed25519-dalek/2.2.0/ed25519_dalek/struct.VerifyingKey.html#method.verify_strict")[Strict Ed25519] without weak keys],[32/64],
  [`mldsa44-columns-link-v2`],[#link("https://doi.org/10.6028/NIST.FIPS.204")[Pure ML-DSA-44], empty context],[1312/2420])

#rid("COL-43") I/V/O MUST apply these substitutions for the key's suite.

+ Replace `EXACTHD1` with `LINKHDR1` in #rref("COL-15") and `EXACTMS4`
  with `LINKMSG1` in #rref("COL-16").
+ Replace `A_x,A_y` in the message and authorization entry with the halves of
  `SHA-256("LINKKEY1"||frame(suite)||frame(rawKey))`.
+ I MUST sign and V MUST verify `SHA-256(suite)||fieldBytes(m)`.

#rid("COL-44") H/V MUST require that suite,
`urn:sparq:vcq:method:exact-g16-linkable:v1`,
`revealed` mode, one pinned issuer, key and method, no trust list or fallback and
`1≤min_credentials=max_credentials≤4`. The `vcq:NativeIssuerKey` uses
`publicKeyMultibase="u"||base64url(rawKey)` without padding.

#rid("COL-45") H MUST refuse disclosure without explicit consent per request.

#rid("COL-46") The presentation's `proofValue` MUST encode the 128-byte Groth16
proof followed by exactly one `fieldBytes(m)||signature` pair per credential
using #rref("COL-44") multibase. Agreements and proofs use strictly increasing
`m`. V checks canonical encodings and each signature against the pinned key
before Groth16 verification.

#rid("COL-47") O/V MUST bind the ordered pairs to the `LINKSTM1` statement.

+ Replace the `EXACTX02` context digest `C` with the halves of
  `SHA-256("LINKCTX1"||fieldBytes(C_hi)||fieldBytes(C_lo)||frame(pairs))`.
+ Insert the recomputed digests in order before the result words.

= Domain labels <sec-col-labels>

#rid("COL-32") I/V/O MUST use the eight-byte domain labels and encodings
in ENC #esec("tab-domains") (#enc("ENC-11")) for SHA-256 and `P`.
In the type digest and `m`, `schema` follows the label. Both methods commit to
`P(EXACTDS1,messageDomain,count,m_0,…)` with `EXACTMS4` for hidden
`urn:sparq:vcq:method:exact-g16:v1` and `LINKMSG1` for §3.8.
The separate 25-byte SHA-256 prefix for deriving the commitment bases
is specified in #cross("ZKSPARQL-EXACT-METHOD","EXACT-28") of #cite("ZKSPARQL-EXACT-METHOD").

= Security considerations <sec-col-security>

This section is non-normative.

Under the stated assumptions, verification authenticates the recomputed
message and issuer policy determines signer acceptability. All premises and inferences for Schnorr are assumptions (#mreq("VCQ-MTH-6")).
#cite("ZKSPARQL-SECURITY") defines CA1–CA7 and #msec("sec-premises")
defines shared premises. Only the ML-DSA-44 issuer signature is
post-quantum. Groth16 soundness, commitments and holder binding remain classical.

#tab((1.7fr,1.7fr,1.6fr,3fr),[Classical (C) and quantum (Q) Schnorr verdicts (#msec("sec-adversaries")). \+ means the property holds under the listed conditions and − means it fails. Every Q success assumes CA5 and quantum bounds.],
  ([Property],[C],[Q],[Consequence]),
  [New message authenticity],[\+ CA6 (#prem("DL-BJJ"), #prem("RF-P2"))],[− #cite("SHOR")],[Only the classical model excludes forgery of messages the key holder never signed.],
  [Fixed message binding],[\+ #prem("CR-P2"), #prem("CR-SHA256")],[\+ Same],[`m` binds inputs, digest preimages, rows and date codes.],
  [Term identity and scoping],[\+ Reversible, CA2 for hashes],[\+ Same],[Equal identities imply equal terms within credentials and after scoping across credentials.],
  [Opening soundness],[\+ #prem("KS"), authenticity, binding, #rref("COL-25")],[− Authenticity fails],[Only in the classical model does an opening tie its authenticated outputs to a message signed by an admitted key.],
  [Graph agreement],[\+ Opening soundness, CA1],[− Authenticity fails],[Agreement and S1 duplicate detection require classical opening soundness and correct issuer projection (CA1).],
  [Date completeness],[\+ CA7],[\+ CA7],[Issued dates pass the calendar check.],
  [Input separation],[\+ CA3, CR-P2],[\+ Same],[CA3 separates inputs and #prem("CR-P2") separates outputs.],
  [Key validity],[\+ #rref("COL-7")],[\+ #rref("COL-7")],[Acceptance always requires a valid Baby Jubjub key.],
  [Graph hiding given `m` alone],[\+ CA4, #prem("RF-P2")],[\+ Same, salt search ≈`2^128`],[Secret salt hides graphs while exposing message equality.],
  [Graph hiding given unsalted data],[− Recomputation],[− Same],[Digests and roots confirm guesses, and some cells reveal terms.],
  [Hidden input privacy],[\+ Method #prem("ZK"), #rref("COL-30")],[\+ Perfect or statistical ZK],[Stored proofs need perfect or statistical zero knowledge against quantum adversaries.])

Sharing issuer keys across suites relies on domain separation and collision
resistance #cite("ZKSPARQL-SECURITY"). Canonicalization needs separate
#rref("COL-20") limits even with fixed page capacities #cite("ZKSPARQL-SECURITY").

= Privacy considerations <sec-col-privacy>

This section is non-normative.

With page lengths and `n` private in openings, hidden mode exposes only results
and public method data, revealed records leave salt with the holder
(#mreq("VCQ-PRE-7")) and disclosed credentials expose the projection
#cite("ZKSPARQL-SECURITY").

#tab((2fr,1.4fr,2fr,1.8fr),[Schnorr observations under #mreq("VCQ-MTH-11"). The configuration and request fix each request-determined value for every holder. A fresh value is sampled anew for each presentation under a stated distribution. Every other observation recurs and is treated as identifying by default.],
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

Both §3.8 suites are linkable by design. Any verifier, issuer or observer
can link every presentation through the only extra disclosures,
the credential's stable digest and signature.
Revealed and disclosed modes are linkable, and hidden unlinkability requires
every observation except the result (#mreq("VCQ-MOD-1")), including the
method's #mreq("VCQ-MTH-11") list, to be request-determined or fresh
#cite("ZKSPARQL-SECURITY").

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

#rref("COL-18") and #sig("SIG-1") forbid these test keys, salts and nonces
for issuance. The verification method is `urn:key:1`. Its key pair comes
from `keypair_from_seed` with 32 bytes of `0x01` as input.
The issuer scalar `a` (32 bytes little-endian) precedes the Multikey below.
The vector signer uses `k=k' mod L` for `k'=P(EXACTSN1,a,m)`. If `k=0`, use `P(EXACTSN1,k',m) mod L`.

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

`licence(1, ["1990-01-01"], false)` in `crates/sparq-zk-exact/src/tests.rs`
uses 32 salt bytes `0x05`, no proof instants, holder key or status entries.
`n=8` leaves 56 zero rows. Position 1 holds `19900101`.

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

Remove A.2's birth date and add ten triples from
`crates/sparq-zk-exact/src/tests/bags.rs`, excluding `urn:equal` and
`urn:local`. Use 32 salt bytes of `0x01` and no proof instants (`n=17`).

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

`checked(1, Some(2), 7)` in `crates/sparq-zk-exact/src/tests/checks.rs`
adds fifteen triples to A.2 (`n=23`). Use A.3 proof instants, 32 holder
seed bytes `0x02` and 32 salt bytes `0x01`.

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

The first release dates from 16 December 2026. Decisions appear in #rref("COL-2"),
#rref("COL-4"), #rref("COL-9"), #rref("COL-22")–#rref("COL-25"),
#rref("COL-29"), #rref("COL-31")–#rref("COL-47") and Tables 8–11.

= References <sec-col-refs>

== Normative references <sec-col-refs-normative>

#references((
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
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
