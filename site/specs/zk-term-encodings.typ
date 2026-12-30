#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "RDF Term Encodings and Primitive Profiles for Zero-Knowledge Proofs")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let anchor(prefix,id) = context {
  let mark = [\[#id\]]
  if target() == "html" {
    html.elem("span", attrs: (class: prefix+"-id", id: prefix+"-"+lower(id)), mark)
  } else if prefix == "req" {
    text(size: 8pt, weight: "bold", fill: rgb("#555"), mark)
  } else { mark }
}
#let rid = anchor.with("req")

#let req(path,id) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: if path == "" {"req-ref"} else {"main-ref"},
      href: path+"#req-"+lower(id)))[#id]
  } else { text(id) }
}
#let section(path,source,name) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: path+"#"+name))[#raw(name)]
  } else [#cite(source) #raw("<"+name+">")]
}

#let rref = req.with("")
#let mreq = req.with("../zksparql-answers/")
#let mrk = req.with("../zk-merkle-cryptosuite/")
#let sig = req.with("../zk-signature-algorithms/")
#let msec = section.with("../zksparql-answers/", "ZKSPARQL-ANSWERS")
#let mrksec = section.with("../zk-merkle-cryptosuite/", "ZK-MERKLE-CRYPTOSUITE")
#let ssec = section.with("../zk-signature-algorithms/", "ZK-SIGNATURE-ALGORITHMS")

#spec-head()

#intro-section("abstract", "Abstract")[
  ZK-TERM-ENCODINGS specifies RDF term encodings and fixed-width keys for comparing
  literal values in ZK-SPARQL proofs. It defines Poseidon2 field, byte and term
  hashes over the BN254 scalar field, registers eight-byte domains for Poseidon2
  and SHA-256, and profiles Ed25519 and P-256 ECDSA.
]

#sotd()

Implementations are research prototypes without an external security audit.
The dependencies #cite("ZKSPARQL-ANSWERS") (Answers) and
#cite("ZK-MERKLE-CRYPTOSUITE") (Merkle) are drafts. Transferred requirements retain
their Merkle identifiers as aliases (@sec-enc-req-index).

#show <tab-domains>: set block(breakable: true)
#set figure.caption(position: top)
#show table: set text(size: 9pt)
#show raw: set text(size: 0.9em)

= Introduction <sec-enc-intro>

This section is non-normative. Its subsections are normative.

#table(columns: (2fr,3fr),
  table.header([Specification],[Use]),
  [Merkle],[The suites construct leaves and signed messages from term encodings and hashes (@sec-enc-encodings, @sec-enc-poseidon).],
  [#cite("ZK-SIGNATURE-ALGORITHMS") (SIG)],[The algorithms apply the field hash `P` to field elements (#rref("ENC-9")).],
  [#msec("sec-in-proof-hash")],[Uses the byte hash `B` on byte strings (#rref("ENC-9")).],
  [#cite("ZKSPARQL-CIRCUIT")],[Labelled field constructions use `P`. Cells under CIRC-30 carry term identities, key classes, comparison keys and datatype identifiers (@sec-enc-terminology, #rref("ENC-10")).],
  [#cite("ZKSPARQL-ZKVM")],[The method reconstructs Merkle leaves from encoded terms and keys, validates Ed25519 and P-256 keys and verifies signatures (#rref("ENC-12")–#rref("ENC-14")).],
  [#cite("ZKSPARQL-DISCLOSURE")],[Full disclosure under DISC-21 uses strict Ed25519 verification (#rref("ENC-13")).],
)

== Terminology <sec-enc-terminology>

#table(columns: (2fr,3fr),
  table.header([Source],[Imported terms]),
  [#cite("RDF12-CONCEPTS")],[Quad, IRI, literal, blank node, lexical form, datatype, language tag, triple term, base direction],
  [#msec("sec-terminology")],[Credential, issuer, holder, proof method, method proof, issuer proof, signed message],
  [#msec("sec-in-proof-hash")],[In-proof hash, field construction],
  [#mrksec("sec-mrk-terminology")],[Member, canonical quads, leaf, quad hash, opening, range opening, public inputs],
  [#mrksec("sec-mrk-partial")],[Selector],
  [#mrksec("sec-mrk-create")],[Create Proof],
  [#mrksec("sec-mrk-verify")],[Verify Proof],
)

The components of a quad `(s,p,o,g)` are the subject, predicate, object and
graph name, respectively. For the unnamed default graph, `g` is the default-graph marker.
The #dfn[term encoding] `enc(t)` represents a term or marker `t` in bytes.

`0x` marks hexadecimal (two digits per byte). `||` concatenates byte strings.
Big-endian order starts with the most significant byte. Little-endian order
starts with the least significant byte.
`r` denotes the prime modulus (@sec-enc-poseidon).

A literal's 31-byte #dfn[comparison key] depends on the member, datatype and
lexical form. Its first byte, the #dfn[key class], indicates the value category
and whether the key represents the value. The remaining 30 bytes form the
#dfn[payload]. The member's #dfn[key profile] selects the base or extended
rules (@sec-enc-key-classes).

A #dfn[domain label] consists of eight ASCII bytes, whether registered or
unregistered. A #dfn[construction] defines a value by hashing a label
followed by a specified sequence of inputs. For these constructions, the
field hash `P` and byte hash `B` take the label's unsigned big-endian integer
first (@sec-enc-poseidon). SHA-256 takes the eight raw bytes first.

The #dfn[specification set] comprises the specifications in the following table.

#table(columns: (auto,1fr),
  table.header([Requirement prefix],[Specification]),
  [VCQ],[Answers],
  [MRK],[Merkle],
  [SIG],[SIG],
  [ENC],[This document],
  [CIRC],[#cite("ZKSPARQL-CIRCUIT") (Circuit) and #cite("ZKSPARQL-CIRCUIT-OPENED-SCANS")],
  [PLAN],[#cite("ZKSPARQL-QUERY-PLAN")],
  [ZKVM],[#cite("ZKSPARQL-ZKVM")],
  [TEE],[#cite("ZKSPARQL-TEE")],
  [DISC],[#cite("ZKSPARQL-DISCLOSURE")],
  [ZKRDF],[#cite("ZKSPARQL-ZKRDF")],
  [COL],[#cite("ZK-COLUMNAR-CREDENTIALS")],
  [EXACT],[#cite("ZKSPARQL-EXACT-METHOD")],
  [PQX],[#cite("ZKSPARQL-EXACT-PQ-METHOD")],
)

#table(columns: (auto,1fr),
  table.header([IRI prefix],[Namespace]),
  [`xsd:`],[`http://www.w3.org/2001/XMLSchema#`],
  [`rdf:`],[`http://www.w3.org/1999/02/22-rdf-syntax-ns#`],
  [`vcq:`],[`https://w3id.org/sparq/vcq#`],
)

== Conformance <sec-enc-conformance>

Everything is normative except the abstract, status, sections marked non-normative,
diagrams, examples and notes. BCP 14 (#cite("RFC2119"), #cite("RFC8174")) applies
only to uppercase MUST and MUST NOT. Each requirement starts with `[ENC-<n>]`.

#table(columns: (auto,1fr),
  table.header([Product class],[Definition]),
  [P, #dfn[processor]],[Software computing term encodings, comparison keys, profile hashes or signature checks for a citing specification, including Merkle issuing and verifying processors],
  [C, #dfn[computation]],[A proof method's computation producing or using these values, including a Merkle opening],
  [U, #dfn[using specification]],[Any citing specification, including Answers, cryptosuites, signature algorithms and proof methods],
)

A product conforms when it meets all requirements in @tab-index for its class
within the operations, roles and profiles U invokes. P and C construct values
and perform checks for their roles. U specifies its assigned parts.
For inputs supplied under #mrk("MRK-50"), #mrk("MRK-52") or #mrk("MRK-56"),
C satisfies each input's defining requirement by performing the corresponding
Merkle checks.

#table(columns: (1fr,auto),
  table.header([Operation],[Requirements by @tab-index class]),
  [Term encoding or key derivation],[#rref("ENC-1")–#rref("ENC-4")],
  [Key use or term comparison in C],[#rref("ENC-5")–#rref("ENC-8")],
  [`P` or `B`],[#rref("ENC-9")–#rref("ENC-10")],
  [Construction labels],[#rref("ENC-11")],
  [Ed25519 key validation],[#rref("ENC-12")],
  [Strict Ed25519 verification when selected],[#rref("ENC-13") after #rref("ENC-12")],
  [P-256 key or signature checks],[#rref("ENC-14")],
)

#mrk("MRK-49"), ZKVM-29 (hidden mode) and DISC-21 (full disclosure)
select strict Ed25519 verification.
A profile that delegates signature checks to a cryptosuite's Verify Proof
follows that cryptosuite.
For example, #msec("sec-profile-rdfc") validates Ed25519 keys under
#rref("ENC-12") and uses `eddsa-rdfc-2022` Verify Proof for signatures.

#note[An `eddsa-sha256-merkle-2026` issuer verifying no signatures applies
#rref("ENC-1")–#rref("ENC-4") and, through #mrk("MRK-3"), #rref("ENC-12").]

= Term Encoding and Comparison Keys <sec-enc-encodings>

== Term encoding <sec-enc-term>

#rid("ENC-1") P and C MUST encode each quad component as a #dfn[kind byte]
followed by the bytes in the order shown in @tab-terms. For a string `x`,
`frame32(x)` prefixes its UTF-8 encoding with the encoding's byte count
as an unsigned 32-bit big-endian integer.

#figure(table(columns: (auto,auto,1fr),
  table.header([Component],[Kind],[Following bytes]),
  [Default-graph marker],[`0x00`],[None],
  [IRI],[`0x01`],[`frame32(IRI)`],
  [Blank node],[`0x02`],[`frame32(canonical label)` omitting `_:`],
  [Literal],[`0x03`],[`frame32(lexical form)`, `frame32(datatype IRI)`,
    `frame32(language tag or empty string)`, comparison key],
),caption: [Term encodings]) <tab-terms>

P and C MUST take Merkle blank-node labels from the canonical quads of
#mrk("MRK-45") (RDFC-1.0 #cite("RDF-CANON")). For blank nodes encoded
outside Merkle members, U MUST name the canonical dataset or scoped labeling
that supplies the labels.
CIRC-43 and CIRC-44 use canonical RDFC-1.0 N-Quads for `ecdsa-rdfc-2019`.
Blank-node labels in results (CIRC-13) are independent of these canonical labels.

P and C MUST encode tagged literals admitted by #rref("ENC-2") with the
datatype `rdf:langString` and a lowercase tag (#mrksec("sec-mrk-transformation")).
`enc'(t)` equals `enc(t)` with any comparison key removed.

#rid("ENC-2") P MUST refuse the entire quad if it contains a triple term,
a literal with a base direction or a string longer than `2^32−1` bytes.

== Comparison keys <sec-enc-keys>

=== What a comparison key is <sec-enc-key-what>

This section is non-normative.

A comparison key (@sec-enc-terminology) records the result of parsing a literal.
Circuits compare keys as unsigned integers below `2^248`. Each fits in one
BN254 scalar field element (@sec-enc-poseidon) #cite("ZKSPARQL-SECURITY").
In class `0x01`, adding `2^239` places negative values before zero.

#figure(table(columns: (auto,auto,1fr),
  table.header([Literal],[Class],[Payload]),
  [`"18"^^xsd:integer`],[`0x01`],[`18·10^18+2^239`],
  [`"018"^^xsd:integer`],[`0x01`],[`18·10^18+2^239`],
  [`"18.0"^^xsd:decimal`],[`0x01`],[`18·10^18+2^239`],
  [`"17.5"^^xsd:decimal`],[`0x01`],[`175·10^17+2^239`],
  [`"2026-06-01T00:00:00Z"^^xsd:dateTime`],[`0x03`],[8-byte prefix `1780272000000+2^63`],
  [`"1e2"^^xsd:double`],[`0x02`],[8-byte prefix `binary64(100)` with sign bit set],
  [`"NaN"^^xsd:double`],[`0x7F`],[Zero. The value is valid and unordered.],
  [`"chat"@fr`],[`0x00`],[Zero. Evaluation uses `chat` and `fr`.],
),caption: [Comparison keys]) <tab-examples>

With the first row's checked key (#rref("ENC-5")), `FILTER(?age >= 18)`
takes one unsigned comparison against the payload derived for `18`.
Later comparisons can reuse the checked key. Joins distinguish the first
three terms despite their equal values.

=== Classes and payloads <sec-enc-key-classes>

A lexical form is valid when its exact character sequence belongs to its
datatype's lexical space in XML Schema Datatypes (XSD, #cite("XMLSCHEMA11-2")).
For `xsd:string`, the `Char` production of #cite("XML11") admits every Unicode scalar value
except U+0000, U+FFFE and U+FFFF. Built-in derivatives of `xsd:integer`
also require a value in the datatype's value space (#cite("XMLSCHEMA11-2")
§§3.4.14–3.4.25). Dates use the proleptic Gregorian calendar.

#rid("ENC-3") P and C MUST assign each literal the comparison key specified
by the member's key profile (Merkle Table 2). The #dfn[extended profile]
uses the first matching row of @tab-classes. The #dfn[base profile] assigns
the all-zero key to every `xsd:date` and built-in `xsd:integer` derivative.
It otherwise follows the extended profile.
Encode numbers as unsigned big-endian integers of the stated widths.
Pad short payloads on the right with zeros to reach 30 bytes.

#figure(table(columns: (auto,1fr,1fr),
  table.header([Class],[Literal (value `v`)],[Payload]),
  [`0x01`],[Valid `xsd:decimal`, `xsd:integer` or built-in integer derivative,
    ≤18 fractional digits after trimming trailing zeros, `abs(v)·10^18 < 2^239`],
    [30 bytes `v·10^18+2^239`, treating `-0` as zero],
  [`0x02`],[Valid `xsd:double` or `xsd:float` except `NaN`],
    [Use 8 bytes. Round doubles to binary64 and floats to binary32
    (#cite("IEEE754"), nearest, ties to even). Widen floats to binary64.
    Replace negative zero with positive zero. If the sign bit is set, invert
    all 64 bits. Otherwise, set the sign bit.],
  [`0x03`],[Valid zoned `xsd:dateTime`, year `0001`–`9999`, time before `24:00:00`,
    ≤3 fractional second digits after trimming trailing zeros],
    [8 bytes, milliseconds since `1970-01-01T00:00:00Z` plus `2^63`],
  [`0x04`],[As `0x03` without timezone],[As `0x03` reading local time as UTC],
  [`0x05`],[Valid `xsd:boolean`],[Use 1 byte. Encode `true` or `1` as `0x01` and `false` or `0` as `0x00`.],
  [`0x06`],[`xsd:string`, valid or invalid, ≤30 UTF-8 bytes without U+0000],[Full UTF-8 lexical form],
  [`0x07`],[Every other `xsd:string`, including invalid forms],[First 30 UTF-8 bytes or all if shorter],
  [`0x08`],[Valid `xsd:date` without timezone, year `0001`–`9999`],[8 bytes, days since `1970-01-01` plus `2^63`],
  [`0x7F`],[Remaining valid literals of listed datatypes],[All zeros],
  [`0x00`],[Other datatypes, tagged literals and remaining invalid forms],[All zeros],
),caption: [Extended profile in priority order]) <tab-classes>

#rid("ENC-4") For hashing (#mrksec("sec-mrk-hashing")), P and C MUST use the
#dfn[legacy timezone reading] only for `eddsa-sha256-merkle-2026`,
`schnorr-poseidon2-merkle-2026` and `mldsa44-poseidon2-merkle-2026`. All other members use the XSD timezone grammar.
The legacy reading applies these steps to an `xsd:dateTime` or `xsd:date`
whose lexical form ends in `Z` followed by `hh:mm`.

+ Replace the final `Z` with `+` in a copy for @tab-classes only.
+ If the profile uses @tab-classes for that datatype, validate the entire
  copy, including the date and offset range. Use the matching row if the
  copy is valid and class `0x00` otherwise.
+ Keep the original lexical form in `enc(t)`.

=== Using keys <sec-enc-key-use>

#rid("ENC-5") C MUST obtain a literal's value directly from its components or
from a stored key that passes the #dfn[key check] below. The components are the
lexical form and datatype IRI, plus the language tag for tagged strings
and the base direction for directional strings.

+ Derive the class and payload under #rref("ENC-3") using the XSD timezone
  grammar for every member.
+ Check that the derived key matches all 31 bytes stored in `enc(t)`.

C MUST NOT use a key that fails the check.

The method specification (U) MUST name a key profile for
literals outside leaves, including query constants and computed values.
C MUST derive every such key it uses from @tab-classes under that profile.
Creation instants and selector constants follow #mrk("MRK-52") and #mrk("MRK-55") respectively.

#rid("ENC-6") C MUST compare keys as values only within one class.
Unsigned payload order determines the results of the #cite("SPARQL12-QUERY")
operators `=`, `!=`, `<`, `>`, `<=` and `>=` within each class from `0x01`
through `0x06` and, for `xsd:date`, within `0x08` (#msec("sec-answers"), Definition 2).
For `0x06`, C MUST first establish that both lexical forms are valid.
UTF-8 byte order matches code-point order. Membership in `0x06` or `0x07` alone
does not establish validity.

Index ordering and selectors (#mrksec("sec-mrk-partial")) compare whole keys as
integers across classes solely to locate quads. #mrk("MRK-55") governs ordering checks.

#rid("ENC-7") For the six operators of #rref("ENC-6") on two checked `0x07` keys
with valid lexical forms and unequal payloads, C MUST use unsigned payload order.
In all other cases outside #rref("ENC-6"), C MUST evaluate the expression
from the literal components under Definition 2, including its error rules,
or refuse. These cases include equal `0x07` payloads, strings of unknown
validity, either key in `0x00` or `0x7F`, different classes, failed checks
and other operations.

Here and in #rref("ENC-8"), a refusal is a query or procedure case under
#mreq("VCQ-ANS-6"), which governs when `Prove` raises `RESULT_NOT_PROVABLE_ERROR`.
The method specification MUST declare its refused cases (@sec-enc-req-index).

Only #rref("ENC-6") and #rref("ENC-7") govern expression evaluation, including
filters. The value order in #msec("sec-canonical-result") is separate.
Within `0x01` or within `0x02`, payload order is the exact numeric order.
For every other pair of valid numeric literals excluding `NaN`, C MUST
compare exact values from lexical forms without numeric promotion or refuse.

#note[`"1.00000001"^^xsd:decimal` equals `"1.0"^^xsd:float` under `=` after
promotion but follows it in value order.]

#rid("ENC-8") C MUST apply #cite("RDF12-CONCEPTS") term equality to every operand,
including constants and computed terms, for `sameTerm`, joins (including `VALUES`),
`DISTINCT`, grouping and `MINUS`. Equal terms share a kind and satisfy its test.

#table(columns: (auto,1fr),
  table.header([Kind],[Equality test]),
  [IRI],[Identical strings],
  [Blank node],[Same label and scope],
  [Literal],[Identical lexical form, datatype IRI and base direction, with language tags matching case-insensitively],
  [Triple term],[Recursive equality of corresponding components],
)

C MUST refuse every case it does not evaluate, including unsupported
triple-term operands. The definition of refusal in #rref("ENC-7") applies.
Functions such as `STRSTARTS` check argument compatibility before reading keys.

Definition 1 in #msec("sec-input") renames blank nodes apart across credentials.
Its blank-node graph names `g_i` also serve as subjects of verified-issuer triples.
Methods represent them under #mreq("VCQ-DAT-2").
The IRI `vcq:verifiedIssuers` is the same term here and in a leaf.

#note[`IN` and `NOT IN` apply SPARQL `=` with error propagation
(#cite("SPARQL12-QUERY") §§17.4.1.8–9). Against itself, `NaN` (@tab-examples)
gives true for `sameTerm` and false for `=` (#rref("ENC-7")).]

=== Why the key is in the leaf <sec-enc-key-leaf>

This section is non-normative.

Issuers (Create Proof), holders (Verify Proof) and openings supply keys in leaves.
Verify Proof recomputes them under #rref("ENC-3")–#rref("ENC-4").
Every member covers the key. The indexed member `schnorr-poseidon2-merkle-pos-2026`
covers it through the #rref("ENC-10") term hash (#mrksec("sec-mrk-index")).
Changing key assignment in leaves requires a new member identifier.

Under Merkle Table 5 and #mrksec("sec-mrk-assumptions"), a verified issuer proof
binds the signer to the comparison-key bytes #cite("ZKSPARQL-SECURITY").
C still applies #rref("ENC-5") before using them as values.
The caller attributes those bytes to the issuer through
#mreq("VCQ-AUT-1") for listed keys or trust lists and #mreq("VCQ-AUT-5") for open
issuers #cite("ZKSPARQL-SECURITY").

= Poseidon2 Profile <sec-enc-poseidon>

The prime modulus `r` equals the BN254 group order.

```
r = 21888242871839275222246405745257275088548364400416034343698204186575808495617
```

A #dfn[field element] is an integer from `0` through `r−1`. Arithmetic is
modulo `r`. Compare these integers directly and serialize each in 32
big-endian bytes. The halves of a 32-byte digest are its first and last
16 bytes, each read as an unsigned big-endian integer.

#rid("ENC-9") P and C MUST compute `P` and `B` as follows.
The state consists of four field elements.
A #dfn[permutation] is a bijection on states. `pi` is the
#cite("POSEIDON2") permutation with the S-box `x^5`, 8 external rounds and
56 internal rounds. Use the matrices and round constants from #cite("NOIR")
`poseidon2_permutation`.

The *field hash* `P(a_1,…,a_m)` takes `m` field elements, where `1≤m<r`.

+ Initialize the state to `(0,0,0,m·2^64)`.
+ For each complete triple of inputs in order, add its elements to state
  positions 1–3 respectively, then apply `pi` to the whole state.
+ If one or two inputs remain, add them starting at position 1 and apply `pi` once.
+ Return the first element of the state.

The *byte hash* `B(d,b)` takes a domain `d` and a byte string `b`.

+ Let `ell` be the length of `b` in bytes, where `0≤ell<r`.
+ Split `b` from the start into 31-byte groups, shortening the last as needed.
  Read group `j` as an unsigned big-endian integer `c_j`.
+ For `k` groups, return `P(d,ell,c_1,…,c_k)`. For an empty string, return `P(d,0)`.

#note[The initial state distinguishes the number of field inputs and `B`
records byte length separately #cite("ZKSPARQL-SECURITY"). For a byte string
`x`, the in-proof hash `urn:sparq:vcq:hash:poseidon2-bn254` returns
`B(VCQDIGST,x)` in 32 big-endian bytes (#msec("sec-in-proof-hash")).
Field constructions use `P` with distinct domains (#mreq("VCQ-HASH-1")).
Each member fixes its issuer-proof hashes independently of the in-proof hash.]

#rid("ENC-10") For an IRI, blank node or literal `t` with kind byte `κ`, P and C MUST
compute the #dfn[term hash] `encF(t)` and #dfn[term identity] `id(t)` as follows
(@tab-domains). The identity is a digest for comparing terms within one credential.
For literals, `k(t)` is the 31-byte key read as an unsigned big-endian integer.
Otherwise `k(t)=0`.

```
encF(t) = P(κ, B(MS26TERM, enc'(t)), k(t))
  id(t) = P(κ, B(MS26TERM, enc'(t)))
```

For the default-graph marker both equal `P(0,B(MS26TERM,0x00),0)`.
A literal's #dfn[datatype identifier] is `B(MS26TYPE,b)` for UTF-8 bytes `b`
of its datatype IRI. Its #dfn[language identifier] is `B(MS26LANG,b)`, where
`b` contains the UTF-8 bytes of the language tag or is empty if the tag is absent.

#note[Barring `P` collisions, equal identities imply equal terms within one credential,
but comparing blank nodes across credentials still requires scope #cite("ZKSPARQL-SECURITY").]

== Domain labels <sec-enc-labels>

#rid("ENC-11") U MUST allocate one row in @tab-domains per construction in
the specification set and use that row's label. U MUST keep labels pairwise
distinct across all rows, including new ones. Only identical constructions
share a row, as #rref("ENC-10") and #mrk("MRK-53") do for `B(MS26TERM,enc'(t))`.

Field constructions of methods outside the specification set have no row.
#mreq("VCQ-HASH-1") governs their labels.

#figure(table(columns: (auto,auto,auto,1fr,1.25fr), inset: 3pt,
  table.header([Label],[Bytes],[Hash],[Used by],[Construction]),
  [`MS26TERM`],[`0x4d5332365445524d`],[`B`],[#rref("ENC-10"), #mrk("MRK-53"), #mrk("MRK-54")],[Inner digest of `enc'(t)` and issuer digest],
  [`MS26TYPE`],[`0x4d53323654595045`],[`B`],[#rref("ENC-10")],[Datatype identifier],
  [`MS26LANG`],[`0x4d5332364c414e47`],[`B`],[#rref("ENC-10")],[Language identifier],
  [`MS26QUAD`],[`0x4d53323651554144`],[`P`],[#mrk("MRK-21")],[Quad hash],
  [`MS26SALT`],[`0x4d53323653414c54`],[`P`],[#mrk("MRK-21"), #mrk("MRK-53"), #mrk("MRK-54")],[Leaf salt],
  [`MS26LEAF`],[`0x4d5332364c454146`],[`P`],[#mrk("MRK-21"), #mrk("MRK-53"), #mrk("MRK-54")],[Leaf],
  [`MS26NODE`],[`0x4d5332364e4f4445`],[`P`],[#mrk("MRK-21"), #mrk("MRK-54")],[Inner node of a quad tree],
  [`MS26SUIT`],[`0x4d53323653554954`],[`B`],[#mrk("MRK-22")],[Suite value for the member identifier],
  [`MS26META`],[`0x4d5332364d455441`],[`P`],[#mrk("MRK-22")],[Proof configuration digest],
  [`MS26MESG`],[`0x4d5332364d455347`],[`P`],[#mrk("MRK-22"), #mrk("MRK-53")],[Signed message],
  [`MS26MLDK`],[`0x4d5332364d4c444b`],[`B`],[#mrk("MRK-65")],[ML-DSA-44 key digest],
  [`ZKSIG_C1`],[`0x5a4b5349475f4331`],[`P`],[#sig("SIG-1"), EXACT-54],[Baby Jubjub Schnorr challenge],
  [`VCQDIGST`],[`0x5643514449475354`],[`B`],[#msec("sec-in-proof-hash"), #mreq("VCQ-HASH-1"), Circuit Table 2],[Poseidon2-BN254 in-proof byte hash],
  [`NQP2DSET`],[`0x4e51503244534554`],[`P`],[Circuit Table 2],[Poseidon2-BN254 dataset commitment],
  [`RDFCMSG1`],[`0x524446434d534731`],[`B`],[Circuit Table 2],[Message word for `ecdsa-rdfc-2019`],
  [`RDFCP256`],[`0x5244464350323536`],[`B`],[Circuit Table 2],[P-256 issuer key as a field element],
  [`MS26CONT`],[`0x4d533236434f4e54`],[`P`],[Circuit Table 2],[Content digest of a Merkle credential],
  [`MS26GRPH`],[`0x4d53323647525048`],[`P`],[`GraphName`, CIRC-22],[Credential graph name],
  [`VCQ_EKEY`],[`0x5643515f454b4559`],[`P`],[CIRC-15],[Trust leaf of an authorization-set entry],
  [`VCQ_EHOL`],[`0x5643515f45484f4c`],[`P`],[CIRC-18],[Holder message],
  [`VCQ_ESNP`],[`0x5643515f45534e50`],[`P`],[CIRC-19],[Digest of a status snapshot],
  [`VCQ_ESLF`],[`0x5643515f45534c46`],[`P`],[CIRC-19],[Status list leaf],
  [`EXACTMS5`],[`0x45584143544d5335`],[`P`],[COL-16, EXACT-24],[Signed message of a columnar credential],
  [`EXACTTB2`],[`0x4558414354544232`],[`P`],[COL-11, EXACT-24],[Page root],
  [`EXACTLP1`],[`0x45584143544c5031`],[`P`],[COL-50, COL-53],[Leaf of a row directory],
  [`EXACTND1`],[`0x45584143544e4431`],[`P`],[COL-50, COL-53],[Inner node of a row directory],
  [`TXTNAME1`],[`0x5458544e414d4531`],[`P`],[COL-51, COL-53],[Root of a name view],
  [`TXTTERM1`],[`0x5458545445524d31`],[`SHA-256`],[COL-51, EXACT-48],[Entry of a computed term in a name view],
  [`TXTRES01`],[`0x5458545245533031`],[`P`],[EXACT-48],[Released computed string],
  [`IRIREF02`],[`0x4952495245463032`],[`P`],[COL-52, COL-53],[Root of a reference column],
  [`IRIPART1`],[`0x4952495041525431`],[`SHA-256`],[COL-52, EXACT-48],[Suffix of a resolved IRI],
  [`EXACTBD1`],[`0x4558414354424431`],[`P`],[COL-12, EXACT-24],[Date column digest],
  [`EXACTSE1`],[`0x4558414354534531`],[`P`],[COL-14, EXACT-27, EXACT-54],[Status entry digest],
  [`EXACTSC1`],[`0x4558414354534331`],[`P`],[COL-17, EXACT-24],[Issuer Schnorr challenge],
  [`EXACTTM1`],[`0x4558414354544d31`],[`SHA-256`],[COL-9],[Hashed term identity],
  [`EXACTTY1`],[`0x4558414354545931`],[`SHA-256`],[COL-15, EXACT-42],[Type digest],
  [`EXACTID1`],[`0x4558414354494431`],[`SHA-256`],[COL-15, EXACT-41],[Digest of issuer and verification method],
  [`EXACTRS1`],[`0x4558414354525331`],[`SHA-256`],[COL-15],[Residual digest],
  [`EXACTHD1`],[`0x4558414354484431`],[`SHA-256`],[COL-15],[Schnorr header digest],
  [`EXACTUR1`],[`0x4558414354555231`],[`SHA-256`],[COL-13, EXACT-27, EXACT-54],[Status list URL digest],
  [`EXACTSN1`],[`0x4558414354534e31`],[`P`],[COL-17],[Issuer Schnorr nonce],
  [`EXACTGN1`],[`0x4558414354474e31`],[`SHA-256`],[EXACT-23],[Graph and blank-node scope],
  [`EXACTHL1`],[`0x4558414354484c31`],[`P`],[COL-41, EXACT-26],[Holder message for the request],
  [`EXACTHN1`],[`0x4558414354484e31`],[`P`],[COL-41, EXACT-26],[Holder Schnorr nonce],
  [`EXACTHC1`],[`0x4558414354484331`],[`P`],[COL-41, EXACT-26],[Holder Schnorr challenge],
  [`EXACTSH3`],[`0x4558414354534833`],[`pi`, capacity word `label·2⁸+mask`],[EXACT-27, EXACT-54],[Status snapshot digest],
  [`EXACTSM1`],[`0x4558414354534d31`],[`P`],[EXACT-54],[Message that signs a status snapshot],
  [`EXACTNY1`],[`0x45584143544e5931`],[`P`],[EXACT-55],[Pseudonym],
  [`EXACTDS1`],[`0x4558414354445331`],[`P`],[COL-32, EXACT-28, PQX-25],[Dataset digest for the commitment],
  [`EXACTX02`],[`0x4558414354583032`],[`SHA-256`],[COL-47, EXACT-40, PQX-26],[Request and result context],
  [`EXACTAU2`],[`0x4558414354415532`],[`P`],[EXACT-41, PQX-26],[High bits of the first word of an issuer authorization row digest],
  [`EXACTST2`],[`0x4558414354535432`],[`P`],[EXACT-42],[Binding word of the hidden statement],
  [`EXACTPI2`],[`0x4558414354504932`],[`P`],[EXACT-42],[Last public input, over the words past the 255th],
  [`LINKHDR1`],[`0x4c494e4b48445231`],[`SHA-256`],[COL-43, PQX-3],[Header digest, separated by the framed suite],
  [`LINKKEY1`],[`0x4c494e4b4b455931`],[`SHA-256`],[COL-43],[Native issuer key digest],
  [`LINKMSG2`],[`0x4c494e4b4d534732`],[`P`],[COL-32, COL-43],[Message digest for native signatures],
  [`LINKCTX1`],[`0x4c494e4b43545831`],[`SHA-256`],[COL-47],[Context with ordered digest and signature pairs],
  [`LINKSTM1`],[`0x4c494e4b53544d31`],[`P`],[COL-47],[Binding word of the revealed statement],
  [`REGKEY01`],[`0x5245474b45593031`],[`SHA-256`],[PQX-3],[Registry issuer key digest],
  [`REGKEYW1`],[`0x5245474b45595731`],[`P`],[PQX-3],[Issuer key word],
  [`REGMSG01`],[`0x5245474d53473031`],[`P`],[PQX-3, PQX-25],[High bits of the first word of a registry credential’s signed message],
  [`REGROOT1`],[`0x524547524f4f5431`],[`SHA-256`],[PQX-7],[Signed registry state],
  [`REGHSEC1`],[`0x5245474853454331`],[`SHA-256`],[PQX-9],[First half of the holder secret input],
  [`REGHSEC2`],[`0x5245474853454332`],[`SHA-256`],[PQX-9],[Second half of the holder secret input],
  [`REGHOLD1`],[`0x524547484f4c4431`],[`P`],[PQX-9, PQX-24, PQX-31],[Holder key],
  [`REGSTAT1`],[`0x5245475354415431`],[`SHA-256`],[PQX-31],[Signed status list of a registry issuer],
  [`REGPSNY1`],[`0x52454750534e5931`],[`P`],[PQX-31],[Pseudonym of a registry holder],
  [`PQCOMMT1`],[`0x5051434f4d4d5431`],[`P`],[PQX-25],[Commitment to the dataset digest],
  [`PQSTMT01`],[`0x505153544d543031`],[`P`],[PQX-26],[Public input of the post-quantum statement],
  [Every other label that starts with `EXACT`, `LINK`, `TXT`, `IRI`, `REG` or `PQ`],[ASCII bytes],[Any],[None],[Reserved, including the labels of superseded formats],
),caption: [Sole domain registry. The `LINK`, `REG` and `PQ` labels are provisional.]) <tab-domains>

#note[Column schema words are message arguments, never labels. COL-2 registers
`LICENCE3`, `LICWIDE3`, `NUMERIC4`, `INDEXED3`, `TEXTMAP1` and `IRIPATH2` and reserves
all others. The following longer ASCII prefixes also fall
outside this registry.]

#table(columns: (auto,auto,1fr), inset: 3pt,
  table.header([Prefix],[Hash],[Construction]),
  [`sparq/exact-g16/commit/v1`],[`SHA-256`],[Commitment bases (EXACT-28)],
  [`sparq/exact-g16/matrices/v2`],[`SHA-256`],[Matrix digest (EXACT-18)],
  [`sparq/exact-g16/pseudonym/scope/v1`],[`SHA-256`],[Pseudonym scope (EXACT-55)],
  [`sparq/exact-g16/blinding/v3`],[`SHAKE256`],[Prover-local randomness (EXACT-43)],
  [Every other prefix that starts with `sparq/exact-g16/`],[Any],[Reserved],
  [`sparq/exact-whir/pseudonym/scope/v1`],[`SHA-256`],[Pseudonym scope (PQX-31)],
  [`sparq/registry/status/v1`],[ML-DSA-44],[Context string of status list signatures (PQX-31)],
  [`sparq-whir/circuit/v2`],[`SHA-256`],[Circuit hash (PQX-16)],
  [`sparq-whir/key`, zero byte],[`SHA-256`],[Key digest (PQX-17)],
  [`sparq-whir/instance`, zero byte],[`SHA-256`],[Instance value (PQX-18)],
)

= Signature Primitive Profiles <sec-enc-primitives>

== Ed25519 <sec-enc-ed25519>

A point's #dfn[order] is the smallest positive number of copies of that point
whose sum is the neutral point (the additive identity).

#rid("ENC-12") P and C MUST refuse an Ed25519 public key unless it decodes
under #cite("RFC8032") §5.1.3 to a point of order greater than 8 and is
that point's canonical 32-byte encoding.

#rid("ENC-13") When a profile selects strict verification, P and C MUST
verify `signature` on the byte string `message` under `publicKey` as follows.
The profile fixes the length of `message`.
Let `G` denote the base point `B` of #cite("RFC8032")
§5.1.7 and `L` its order.

+ Return false unless `publicKey` passes #rref("ENC-12") and `signature` is 64 bytes.
+ Split `signature` into the first 32 bytes `R` and the last 32 bytes `S`.
+ Read `S` as a little-endian integer. Return false if `S≥L`, if `R` fails to
  decode or if the decoded point has order at most 8.
+ Compute `SHA-512(R || publicKey || message)` on the received bytes.
  Reduce the digest's little-endian integer modulo `L` to obtain `k`.
+ Let `A` be the point encoded by `publicKey`. Return true exactly when the
  encoding of `[S]G − [k]A` equals the received bytes of `R`.

== ECDSA over P-256 <sec-enc-p256>

#rid("ENC-14") P and C MUST use the 33-byte compressed encoding of a finite
P-256 point (#cite("SEC1") §2.3.3) for public keys and 64 bytes `ρ || σ` for signatures.
`ρ` and `σ` encode the two signature scalars of #cite("RFC4754") §7 in order
as 32-byte unsigned big-endian integers (#cite("VC-DI-ECDSA") §3).

Let `N` be the P-256 group order. P and C MUST accept a signature on a message
`m` exactly when `1≤ρ,σ≤N−1` and #cite("FIPS186-5") §6.4.2 verifies `(ρ,σ)`
under the public key using `SHA-256(m)`. The pairs `(ρ,σ)` and `(ρ,N−σ)` give the
same verification result. C may use `min(σ,N−σ)` in place of `σ` for verification.

= Security Considerations <sec-enc-security>

This section is non-normative. #msec("sec-premises") defines shared premises.

== Separation of hash inputs <sec-enc-sec-domains>

Distinct registered labels separate calls to the same hash under CR-P2 or
CR-SHA256, with PRE-P2 a separate preimage assumption #cite("ZKSPARQL-SECURITY").
DPI (#ssec("sec-sig-premises")) and, for members, MA2 (#mrksec("sec-mrk-assumptions"))
assume separation among signature operations and between them and term or
Merkle hashes #cite("ZKSPARQL-SECURITY").

== Premises of the signature profiles <sec-enc-sec-premises>

Callers who derive existential unforgeability under chosen-message attack
(EUF-CMA) for #rref("ENC-13") from DL-Ed25519 rely on DLE (#mrksec("sec-mrk-pq"))
and treat MA1 as an assumption #cite("ZKSPARQL-SECURITY").
The unforgeability of #rref("ENC-14") depends on DL-P256 and its conditions
#cite("ZKSPARQL-SECURITY").

A method checking either signature inside its computation states the check's assurance
(#cite("ZKSPARQL-CIRCUIT") Table 2 for `ecdsa-rdfc-2019`).

== Maturity <sec-enc-sec-maturity>

Published standards specify Ed25519 and P-256 ECDSA. This document defines
the Poseidon2 byte hash `B` (#rref("ENC-9")).

= Privacy Considerations <sec-enc-privacy>

This section is non-normative.

== Comparison keys <sec-enc-priv-keys>

Public literals reveal their keys, which can expose comparison values, whole
strings or up to 30 leading bytes #cite("ZKSPARQL-SECURITY").
#mrk("MRK-34") keeps keys private with terms. Each method specifies which keys it transmits.
#mreq("VCQ-MTH-11") classifies displayed keys as recurring and identifying a
credential or holder unless the method proves that the configuration and
the query request alone determine them.

== Term hashes and identifiers <sec-enc-priv-hashes>

Deterministic #rref("ENC-10") outputs omit tree salt, allowing recipients to
recognize repeats across presentations and test guesses from small sets
#cite("ZKSPARQL-SECURITY"). A method disclosing #rref("ENC-10") outputs declares
the disclosure under #mreq("VCQ-MTH-5") and lists under #mreq("VCQ-MTH-11")
the values that can recur across presentations.

For covered configurations and adversaries, zero knowledge limits proof leakage
about private values to what public inputs and declared disclosures determine
#cite("ZKSPARQL-SECURITY"). Public inputs can confirm guesses, and hiding commitments
or signed messages depends on method assumptions such as MA3 for salted messages
(#mrksec("sec-mrk-assumptions"), #cite("ZKSPARQL-SECURITY")).

= Appendix A · Test vectors <sec-enc-vectors>

This section is non-normative.

Digests use hexadecimal. The #link("https://w3id.org/sparq/vcq/vectors/zk-term-encodings-appendix-a.json")[JSON vectors]
are keyed by requirement. #link("https://w3id.org/sparq/vcq/vectors/index.json")[`index.json`]
gives the status of each set. The hashing vectors for each member appear in
#mrksec("sec-mrk-vectors").

== Poseidon2 profile <sec-enc-vec-poseidon>

For `schnorr-poseidon2-merkle-2026`, `pi(0,0,0,0)` returns these elements in order.

```
0x18dfb8dc9b82229cff974efefc8df78b1ce96d9d844236b496785c698bc6732e
0x095c230d1d37a246e8d2d5a63b165fe0fade040d442f61e25f0590e5fb76f839
0x0bb9545846e1afa4fa3c97414a60a20fc4949f537a68cceca34c5ce71e28aa59
0x18a4f34c9c6f99335ff7638b82aeed9018026618358873c982bbdde265b2ed6d
```

#rref("ENC-10") gives this default-graph term hash.

```
0x14acf45f4341c42ed4a746a67fefb355e7f484690e941d3d778167a9457090aa
```

== Comparison keys <sec-enc-vec-keys>

#figure(table(columns: (auto,auto,auto,1fr),
  table.header([Literal],[Base class],[Extended class],[Extended payload]),
  [`"1970-01-01"^^xsd:date`],[`0x00`],[`0x08`],[Prefix `0x8000000000000000`],
  [`"1970-01-01Z"^^xsd:date`],[`0x00`],[`0x7F`],[Zero],
  [`"255"^^xsd:unsignedByte`],[`0x00`],[`0x01`],[`255·10^18+2^239` in 30 bytes],
  [`"256"^^xsd:unsignedByte`],[`0x00`],[`0x00`],[Zero],
),caption: [Class bytes by profile. All four base keys are zero.]) <tab-profiles>

Under the legacy reading, `"2000-02-29T00:00:00Z05:30"^^xsd:dateTime` has
class `0x03` and the payload begins with `0x800000dd9978c040`.
The lexical form is invalid under the XSD timezone grammar. A
`lms-poseidon2-merkle-2026` leaf holding this literal therefore stores
the all-zero key (class `0x00`). The check in #rref("ENC-5") derives that
same key, so the stored legacy key fails.
For this literal, `schnorr-poseidon2-merkle-2026` and
`schnorr-poseidon2-merkle-pos-2026` give the same `id(t)` but different
`encF(t)` values unless `P` produces a collision.
The date in `"2001-02-29T00:00:00Z05:30"^^xsd:dateTime` is invalid under
both readings (`0x00`).

For `"1970-01-01Z05:30"^^xsd:date` all legacy members preserve
`1970-01-01Z05:30` in `enc(t)`. The temporary form `1970-01-01+05:30` is a valid zoned date.

#table(columns: (3fr,2fr),
  table.header([Member],[Outcome]),
  [`schnorr-poseidon2-merkle-2026`, `mldsa44-poseidon2-merkle-2026`],[The extended profile gives `0x7F` under the legacy reading.],
  [`eddsa-sha256-merkle-2026`],[The base profile assigns the all-zero key.],
  [`eddsa-sha256-merkle-salted-2026`, `lms-poseidon2-merkle-2026`,
   `schnorr-poseidon2-merkle-pos-2026`],[The form is invalid under XSD, giving `0x00`.],
)

= Appendix B · Requirement index <sec-enc-req-index>

Merkle's index marks all aliases as moved except #mrk("MRK-3"), which
remains active and delegates its Ed25519 rule to #rref("ENC-12").

#figure(table(columns: (auto,1fr,auto,2fr),
  table.header([ID],[Merkle alias],[Section],[Classes and U roles]),
  [#rref("ENC-1")],[#mrk("MRK-7")],[@sec-enc-term],[P, C, U (external blank-node labeling)],
  [#rref("ENC-2")],[#mrk("MRK-8")],[@sec-enc-term],[P],
  [#rref("ENC-3")],[#mrk("MRK-10")],[@sec-enc-key-classes],[P, C],
  [#rref("ENC-4")],[#mrk("MRK-11")],[@sec-enc-key-classes],[P, C],
  [#rref("ENC-5")],[#mrk("MRK-9")],[@sec-enc-key-use],[C, U (method author, key profile)],
  [#rref("ENC-6")],[#mrk("MRK-12")],[@sec-enc-key-use],[C],
  [#rref("ENC-7")],[#mrk("MRK-13")],[@sec-enc-key-use],[C, U (method author, refusals)],
  [#rref("ENC-8")],[#mrk("MRK-14")],[@sec-enc-key-use],[C],
  [#rref("ENC-9")],[#mrk("MRK-19")],[@sec-enc-poseidon],[P, C],
  [#rref("ENC-10")],[#mrk("MRK-20")],[@sec-enc-poseidon],[P, C],
  [#rref("ENC-11")],[New],[@sec-enc-labels],[U (construction author, label allocation)],
  [#rref("ENC-12")],[#mrk("MRK-3"), Ed25519 rule],[@sec-enc-ed25519],[P, C],
  [#rref("ENC-13")],[#mrk("MRK-31")],[@sec-enc-ed25519],[P, C],
  [#rref("ENC-14")],[New],[@sec-enc-p256],[P, C],
),caption: [Active requirements]) <tab-index>

= Appendix C · Revision history <sec-enc-revisions>

This section is non-normative.

The first version (16 December 2026) transferred the aliased requirements,
key privacy and Appendix A vectors from Merkle. It added @tab-domains,
digest halves and a P-256 profile combining circuit and zkVM rules.

The later changes of that day limited DPI to signature operations, defined the member
identifier of the key leaf and took the scalar names, encoding and verification of
#rref("ENC-14") from #cite("RFC4754"), #cite("SEC1") and #cite("FIPS186-5"). Columnar
suite v3 replaced `EXACTMS4` and `LINKMSG1`, added seven labels and reserved the
remaining labels with the same prefixes. Exact method version 2 (24 December 2026)
added `EXACTAU2`, `EXACTSH3`, `EXACTPI2` (replacing `EXACTPI1` on 28 December 2026) and the prefix `sparq/exact-g16/matrices/v2`.
The labels and the prefix that only version 1 used became reserved on 28 December 2026.
On that day the ML-DSA-44 Merkle member took the Poseidon2 profile and added `MS26MLDK`.
Signed status and pseudonyms of the exact method then added `EXACTSM1`, `EXACTNY1` and the prefix `sparq/exact-g16/pseudonym/scope/v1`.

= References <sec-enc-refs>

== Normative references <sec-enc-refs-normative>

#references((
  ("FIPS186-5", [NIST. #emph[Digital Signature Standard (DSS)]. FIPS PUB 186-5, February
    2023.]),
  ("IEEE754", [IEEE. #emph[IEEE Standard for Floating-Point Arithmetic]. IEEE 754-2019.]),
  ("NOIR", [Noir Language contributors. #emph[The Noir programming language], version
    1.0.0-beta.21, file `acvm-repo/bn254_blackbox_solver/src/poseidon2.rs` with
    `poseidon2_constants.rs`. https://github.com/noir-lang/noir/tree/v1.0.0-beta.21.]),
  ("POSEIDON2", [Grassi, L.; Khovratovich, D.; Schofnegger, M. #emph[Poseidon2: a faster
    version of the Poseidon hash function]. AFRICACRYPT 2023.
    https://eprint.iacr.org/2023/323.]),
  ("RDF-CANON", [Longley, D.; Kellogg, G.; Yamamoto, D. (eds). #emph[RDF Dataset
    Canonicalization]. W3C Recommendation, 21 May 2024.
    https://www.w3.org/TR/2024/REC-rdf-canon-20240521/.]),
  ("RDF12-CONCEPTS", [Kellogg, G.; Hartig, O.; Champin, P.-A.; Seaborne, A. (eds).
    #emph[RDF 1.2 Concepts and Abstract Data Model]. W3C Candidate Recommendation Snapshot,
    7 April 2026. https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC4754", [Fu, D.; Solinas, J. #emph[IKE and IKEv2 Authentication Using the Elliptic
    Curve Digital Signature Algorithm (ECDSA)]. RFC 4754, IETF, January 2007.
    https://www.rfc-editor.org/rfc/rfc4754.]),
  ("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm
    (EdDSA)]. RFC 8032, IRTF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("SEC1", [Standards for Efficient Cryptography Group. #emph[SEC 1: Elliptic Curve
    Cryptography]. Version 2.0, 21 May 2009. https://www.secg.org/sec1-v2.pdf.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("VC-DI-ECDSA", [Sporny, M.; Longley, D.; Bernstein, G. (eds). #emph[Data Integrity ECDSA
    Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-ecdsa-20250515/.]),
  ("XML11", [Bray, T.; Paoli, J.; Sperberg-McQueen, C. M.; Maler, E.; Yergeau, F.;
    Cowan, J. (eds). #emph[Extensible Markup Language (XML) 1.1 (Second Edition)]. W3C
    Recommendation, 16 August 2006. https://www.w3.org/TR/2006/REC-xml11-20060816/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("ZK-MERKLE-CRYPTOSUITE", [The sparq project. #emph[Merkle-Root Cryptosuites for RDF
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-merkle-cryptosuite`, #link("../zk-merkle-cryptosuite/").]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-enc-refs-informative>

#references((
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Published on this site as `zksparql-security`,
    #link("../zksparql-security/").]),
  ("ZK-COLUMNAR-CREDENTIALS", [The sparq project. #emph[Columnar Credentials for
    Zero-Knowledge Proofs over RDF]. Unofficial Proposal Draft, 24 December 2026. Published
    on this site as `zk-columnar-credentials`, #link("../zk-columnar-credentials/").]),
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project. #emph[Poseidon2 Signature Algorithms for
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-signature-algorithms`, #link("../zk-signature-algorithms/").]),
  ("ZKSPARQL-CIRCUIT", [The sparq project. #emph[Circuit Proof Method for SPARQL Query
    Answers]. Proof method specification of this set. Published on this site as
    `zksparql-circuit-method`, #link("../zksparql-circuit-method/").]),
  ("ZKSPARQL-CIRCUIT-OPENED-SCANS", [The sparq project. #link("../zksparql-circuit-opened-scans/")[#emph[Opened Scans: an Extension of the Circuit Proof Method for Indexed Merkle-Root Credentials]].]),
  ("ZKSPARQL-DISCLOSURE", [The sparq project. #emph[Disclosure Proof Methods for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-disclosure-methods`, #link("../zksparql-disclosure-methods/").]),
  ("ZKSPARQL-EXACT-METHOD", [The sparq project. #emph[Exact Proof Method for SPARQL Query
    Answers]. Proof method specification of this set. Published on this site as
    `zksparql-exact-method`, #link("../zksparql-exact-method/").]),
  ("ZKSPARQL-EXACT-PQ-METHOD", [The sparq project. #emph[Post-Quantum Exact Proof Method for SPARQL
    Query Answers]. Proof method specification of this set. Published on this site as
    `zksparql-exact-pq-method`, #link("../zksparql-exact-pq-method/").]),
  ("ZKSPARQL-QUERY-PLAN", [The sparq project. #link("../zksparql-query-plan/")[#emph[Query Plans for Zero-Knowledge SPARQL Proofs]].]),
  ("ZKSPARQL-TEE", [The sparq project. #link("../zksparql-tee-method/")[#emph[Trusted Execution Proof Method for SPARQL Query Answers]].]),
  ("ZKSPARQL-ZKRDF", [The sparq project. #link("../zksparql-zkrdf-method/")[#emph[zkRDF Proof Method for SPARQL Query Answers]].]),
  ("ZKSPARQL-ZKVM", [The sparq project. #emph[zkVM Proof Method for SPARQL Query Answers].
    Proof method specification of this set. Published on this site as
    `zksparql-zkvm-method`, #link("../zksparql-zkvm-method/").]),
))
