// Merkle-root cryptosuites for RDF verifiable credentials: Data Integrity cryptosuites in
// which the issuer signs one salted message that commits to a Merkle tree with one leaf per
// quad of the credential. The main specification's issuance profile vcq:MerkleRoot says how
// such a credential becomes the RDF graph a query reads; this document defines the suites.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Merkle-Root Cryptosuites for RDF Verifiable Credentials")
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


// An open issue (W3C style). Local fallback with the look of `note`, until `_lib/spec.typ`
// provides `issue`.
#let issue(n, body) = context {
  if target() == "html" {
    html.elem("aside", attrs: (class: "note issue", id: "issue-" + str(n)))[
      #html.elem("span", attrs: (class: "note-title"))[Issue #n]
      #body
    ]
  } else {
    block(width: 100%, inset: 8pt, radius: 3pt, stroke: (left: 3pt + rgb("#c80")), fill: rgb("#fff8ec"))[
      #strong[Issue #n.] #body
    ]
  }
}

#spec-head()

#intro-section("abstract", "Abstract")[
  This specification defines the Merkle-root cryptosuites, a family of Data Integrity
  cryptosuites for verifiable credentials expressed in RDF. The issuer canonicalizes the
  credential, hashes each of its quads to a leaf of a Merkle tree, and signs one message
  computed from the root of the tree, the number of quads, a random salt and the proof
  configuration. A party that holds the quads, the salt and the proof configuration
  recomputes that message and checks the signature over it. A proof method that keeps
  the credential with its holder recomputes the message inside its computation, on
  private inputs, and the signature is checked there or by the verifier. The encoding of each literal carries a comparison key, a number computed from
  the literal's datatype and lexical form; for two literals whose keys have one class
  that represents a value, comparing the keys compares the values. Four members combine
  SHA-256 with Ed25519 or ML-DSA-44, and Poseidon2 with a Schnorr signature. A fifth,
  provisional member adds a tree sorted by predicate, object and subject, from which a
  computation authenticates the quads with a given predicate, or predicate and object,
  and shows that the credential has no other such quad.
]

#sotd()

This document describes research prototypes that have had no external security audit. It
was written against the sparq repository at commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`. That code issues and verifies three of the
members over canonical N-Quads. The steps that start from a JSON-LD document and the
`proofValue` encoding are specified here and have no implementation yet. @sec-mrk-status
gives the status of each member and the known differences between the code and this
document.

Two members are at risk: `mldsa44-sha256-merkle-2026` and the provisional
`schnorr-poseidon2-merkle-pos-2026`. Three issues are open: the term hash of the
provisional member (Issue 1), the N-Quads form under two older identifiers (Issue 2) and
the assumed steps of the security table (Issue 3).

The document is written as input for standardization, with classes of products, a
registry of members, numbered issues and a test-vector plan. It depends on #cite("ZKSPARQL-ANSWERS"), a draft, for the issuance profile and the
signature modes.

= Introduction <sec-mrk-intro>

This section is non-normative. Its subsections @sec-mrk-terminology,
@sec-mrk-conformance and @sec-mrk-members are normative.

The cryptosuite `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") signs two hashes: one of the proof
configuration and one of the whole credential in its RDFC-1.0 canonical form
#cite("RDF-CANON"). A verifier that holds the credential recomputes both hashes and checks
the signature.

Some proof methods of #cite("ZKSPARQL-ANSWERS") keep the credentials with the holder. For
such a method, the verifier's request names a verification key, which fixes one
computation (#msec("sec-entries")). The holder service runs that computation on the
credentials and the query and produces a method proof. The verifier checks the method
proof against a list of values that it computes itself from the request, the result and
the presentation: the #emph[public inputs] of the computation. Every other input, such as
a credential or its issuer proof, is a #emph[private input] and stays with the holder.
An accepted method proof tells the verifier, under the assumptions
of the proof method, that the computation accepted for those public inputs and some
private inputs. Every check of a credential that the verifier relies on is therefore a
step of the computation, or a check that the verifier performs on a value that the
presentation reveals. Over an `eddsa-rdfc-2022` credential the steps of the computation
include canonicalizing and hashing the whole document.

In the cryptosuites of this document the issuer canonicalizes the credential and commits
to the outcome quad by quad. The computation of a proof method takes the quads, the tree
salt and the digest of the proof configuration as private inputs and recomputes the
signed message from them. The issuer signature over that message is checked inside the
computation in hidden mode and by the verifier in revealed mode. Canonicalization of the
document stays with the issuer, and the holder checks it once, with Verify Proof, when
it receives the credential.

/ Merkle tree: The issuer hashes each canonical quad to a digest, the quad's leaf. It
  hashes the leaves in pairs, level by level, until one digest remains, the root. For a
  fixed number of leaves, two different sequences of leaves with one root contain a
  collision of the hash function.
/ Tree salt: A party that receives a signed message needs this random value, which the
  issuer draws for each credential, to test a guess of the credential's content
  (@sec-mrk-sec-salt).
/ Comparison key: A number that a member computes from a literal's datatype and lexical
  form. Two keys of one class that represents a value, such as two decimals, two dates
  or two short strings, have the order of the two values (@sec-mrk-keys).
/ Index tree: In the indexed member, a second tree over the same quads, sorted by
  predicate, then by the comparison key of the object, then by object, subject and graph
  name. The quads with a given predicate, with a given predicate and object, or with a
  given predicate and an object value in an interval of one key class, are neighbours in
  it, and the quad before them and the quad after them, where the tree has one, show that
  it holds no other (@sec-mrk-partial).

#table(
  columns: (0.8fr, 3fr),
  table.header[Role][Algorithms of this document that it runs],
  [Issuer], [Create Proof (@sec-mrk-create).],
  [Holder], [Verify Proof (@sec-mrk-verify) on a credential that it receives. This is the
    call of the issuance profile of #msec("sec-profile-merkle").],
  [Proof method], [An opening (@sec-mrk-opening, @sec-mrk-partial) inside its
    computation.],
  [Verifier], [In revealed mode, Signature Verification (@sec-mrk-verification), which is
    the signature check of #msec("sec-alg-records"). In disclosed mode, Verify Proof.],
)

Table 1: the roles and their algorithms.

A zero-knowledge virtual machine runs an
ordinary program, often with SHA-256 as an accelerated operation, which the members with
SHA-256 and Ed25519 use. An arithmetic circuit computes with integers modulo a prime, the
elements of a #emph[field]\; Poseidon2 #cite("POSEIDON2") hashes such elements, and the
Schnorr signature of @sec-mrk-schnorr uses a curve over the same field. ML-DSA-44
#cite("FIPS204") is designed to resist an adversary with a quantum computer
(@sec-mrk-pq).

== Terminology <sec-mrk-terminology>

This document uses the following terms as their sources define them: _verifiable
credential_ (shortened to _credential_), _issuer_, _holder_ and _verifier_ from
#cite("VC-DATA-MODEL-2.0")\; _data integrity proof_, _cryptosuite_, _proof options_,
_verification method_, _unsecured data document_ and _secured data document_ from
#cite("VC-DATA-INTEGRITY")\; _Multikey_ and _multibase_ from #cite("CID")\; _quad_, _IRI_,
_literal_, _blank node_, _lexical form_, _datatype_, _language tag_, _triple term_ and
_base direction_ from #cite("RDF12-CONCEPTS")\; _canonical N-Quads_ from
#cite("RDF-CANON")\; and _issuance profile_, _issuer proof_, _issuer signature_, _signed
message_, _proof method_, _method proof_, _signature mode_, _hidden mode_, _revealed mode_
and _disclosed mode_ from #msec("sec-terminology") and #msec("sec-modes"). The issuer proof
of a credential secured by this document is its data integrity proof.

/ #dfn[member]: One cryptosuite of the family, named by its `cryptosuite` value
  (@sec-mrk-members).
/ #dfn[canonical quads]: The quads that Transformation returns for a credential
  (@sec-mrk-transformation), with the blank node labels of RDFC-1.0.
/ #dfn[term encoding]: The byte string $"enc"(t)$ that represents a term $t$ of a quad
  (@sec-mrk-term).
/ #dfn[comparison key]: The 31 bytes that a member assigns to a literal as a function of
  its datatype and lexical form (@sec-mrk-keys). Its first byte is the #dfn[key class],
  and the 30 bytes after it are the #dfn[payload].
/ #dfn[key profile]: The choice, #emph[base] or #emph[extended], of the datatypes whose
  literals receive a key class that represents their value (@sec-mrk-key-classes).
/ #dfn[quad hash]: The digest of the four term encodings of a quad, a function of the
  quad and the member.
/ #dfn[tree salt]: The random value that the issuer draws for one credential and hashes
  into the signed message.
/ #dfn[leaf salt]: A value derived from the tree salt and the position of a leaf.
/ #dfn[leaf]: The digest that a Merkle tree holds for one quad.
/ #dfn[Merkle tree]: The binary tree of digests over a sequence of leaves, in which each
  inner node is the digest of its two children. Its #dfn[Merkle root] is the node at the
  top.
/ #dfn[hash profile]: The functions with which a member hashes a term, a quad, a leaf, an
  inner node of a tree and the signed message (@sec-mrk-sha, @sec-mrk-poseidon).
/ #dfn[opening]: The part of a proof method's computation that authenticates quads of one
  credential against its signed message (@sec-mrk-opening, @sec-mrk-partial).

The signed message of a member is 32 bytes.

Notation. A byte is written as two hexadecimal digits with the prefix `0x`; `||` joins
byte strings; $"u32"(x)$ is the integer $x$ as four bytes, most significant byte first. A
quad is written $(s, p, o, g)$, where $g$ is its graph name or stands for the default
graph. The number of quads of one credential is $n$; in #cite("ZKSPARQL-ANSWERS") the same
letter counts credentials. Positions in a sequence count from 0. The prefix `sec:` stands
for `https://w3id.org/security#`, `xsd:` for `http://www.w3.org/2001/XMLSchema#` and
`rdf:` for `http://www.w3.org/1999/02/22-rdf-syntax-ns#`.

== Conformance <sec-mrk-conformance>

The abstract, the status section, the sections marked as non-normative, and all diagrams,
examples and notes in this specification are non-normative. Everything else is normative.
The key words #strong[MUST] and #strong[MUST NOT] in this document are to be
interpreted as described in BCP 14 #cite("RFC2119") #cite("RFC8174") when, and only when,
they appear in all capitals.

A feature marked as at risk is normative in this draft and can change or leave a later
one.

Each requirement carries an identifier of the form `MRK-<n>`, printed in brackets where it
begins. @sec-mrk-req-index assigns each identifier to the classes of products that it
binds. An identifier that is absent from the index is retired.

This document is a cryptographic suite specification in the sense of
#cite("VC-DATA-INTEGRITY"), section 3. It defines six classes of products.

/ #dfn[conforming proof] (D): A data integrity proof that meets @sec-mrk-proof.
/ #dfn[issuing processor] (I): Software that implements Create Proof (@sec-mrk-create)
  for at least one member.
/ #dfn[verifying processor] (V): Software that implements Verify Proof (@sec-mrk-verify)
  and Signature Verification (@sec-mrk-verification) for at least one member.
/ #dfn[conforming opening] (O): The part of a proof method that authenticates credentials
  of at least one member by the openings of @sec-mrk-opening or @sec-mrk-partial and uses
  the values that they return.
/ #dfn[proof method specification] (M): The document that specifies a proof method with a
  conforming opening.
/ #dfn[member specification] (S): A document that defines a further member
  (#rref("MRK-57")).

A product conforms when it meets every requirement that @sec-mrk-req-index assigns to its
class, for the members that it implements.

#rid("MRK-1")
A claim that a product conforms to this specification #strong[MUST] name the class and the
members and, for a processor, the limits of #rref("MRK-28").

== Members <sec-mrk-members>

#table(
  columns: (2.3fr, 1.3fr, 0.8fr, 1.5fr, 1fr),
  table.header[Identifier][Hash profile][Key profile][Signature algorithm][Openings],
  [`eddsa-sha256-merkle-2026`], [original SHA-256 (@sec-mrk-sha)], [base],
    [Ed25519 #cite("RFC8032")], [whole tree],
  [`eddsa-sha256-merkle-salted-2026`], [salted SHA-256 (@sec-mrk-sha)], [extended],
    [Ed25519 #cite("RFC8032")], [whole tree],
  [`schnorr-poseidon2-merkle-2026`], [Poseidon2 (@sec-mrk-poseidon)], [extended],
    [Schnorr over Baby Jubjub (@sec-mrk-schnorr)], [whole tree],
  [`mldsa44-sha256-merkle-2026` (at risk)], [original SHA-256 (@sec-mrk-sha)], [base],
    [ML-DSA-44 #cite("FIPS204")], [whole tree],
  [`schnorr-poseidon2-merkle-pos-2026` (provisional, at risk)], [Poseidon2 with an
    index tree (@sec-mrk-index)], [extended], [Schnorr over Baby Jubjub
    (@sec-mrk-schnorr)], [whole tree, path, range],
)

Table 2: the registry of members. A #dfn[Poseidon2 member] has a Poseidon2 hash profile,
and a #dfn[SHA-256 member] a SHA-256 hash profile.

An identifier fixes every encoding of its member. The first three identifiers are in use.
This version keeps their term encodings, hash profiles and signed messages, narrows the
proof configurations that they accept (#rref("MRK-29"), #rref("MRK-30")), and leaves the
N-Quads form of two of them open (Issue 2).

#rid("MRK-2")
A processor #strong[MUST] process an issuer proof with the algorithms of the member that
its `cryptosuite` value names, and #strong[MUST] refuse an issuer proof whose `cryptosuite`
value names a member that it lacks.

#rid("MRK-57")
A specification that defines a further member #strong[MUST] give it a new identifier and
#strong[MUST] state each column of Table 2, the Multikey encoding and key validity rule of
its keys (@sec-mrk-vm), its proof bytes (@sec-mrk-proof), its signed message, the openings
that it supports, and its rows of Table 8. A change to any encoding of a member
#strong[MUST] take a new identifier.

= Data Model <sec-mrk-data>

== Verification methods <sec-mrk-vm>

The verification method of an issuer proof is a Multikey #cite("CID"). Its
`publicKeyMultibase` value is the #dfn[Multikey encoding] of the public key.

#table(
  columns: (1.3fr, 3fr),
  table.header[Signature algorithm][Multikey encoding],
  [Ed25519], [As #cite("VC-DI-EDDSA"), section 2.1.1: the base58-btc encoding (header `z`)
    of the bytes `0xed 0x01` followed by the 32-byte public key.],
  [Schnorr over Baby Jubjub], [The base16 lower-case encoding (header `f`) of the bytes
    `0x81 0x80 0xc0 0x01` followed by the coordinate $x$ and then the coordinate $y$ of
    the public key, each as 32 bytes, most significant byte first. The value has 137
    characters.],
  [ML-DSA-44 (at risk)], [The base58-btc encoding (header `z`) of the bytes `0x90 0x24`
    followed by the 1312-byte public key of #cite("FIPS204").],
)

Table 3: public keys as Multikey values.

The bytes `0x81 0x80 0xc0 0x01` are the unsigned varint of the multicodec code `0x300001`,
which lies in the range that #cite("MULTICODEC") reserves for private use; a registered
code would replace it in a later identifier. The bytes `0x90 0x24` are the varint of the
code `0x1210`, which #cite("MULTICODEC") lists for `mldsa-44-pub` with the status draft.

#rid("MRK-3")
The #dfn[key validity rule] accepts a public key in exactly these cases, and a processor
#strong[MUST] refuse every other key. An Ed25519 key is 32 bytes that decode to a point of
the curve as #cite("RFC8032"), section 5.1.3, describes, that are the encoding of that
point, and the point has an order greater than 8. A Baby Jubjub key is a pair of
coordinates below the field modulus $r$ (@sec-mrk-poseidon) that is a point of the curve
of @sec-mrk-schnorr, lies in its subgroup of prime order $L$, and differs from the neutral
point $(0, 1)$. An ML-DSA-44 key is 1312 bytes.

== Proof representations <sec-mrk-proof>

#rid("MRK-39")
An issuer proof of a member #strong[MUST] be a map with exactly the following members,
each a string, with the meaning that #cite("VC-DATA-INTEGRITY"), section 2.1, gives them:

/ `type`: `DataIntegrityProof`.
/ `cryptosuite`: The identifier of the member (Table 2).
/ `verificationMethod`: The absolute IRI of a verification method of @sec-mrk-vm.
/ `proofPurpose`: `assertionMethod`.
/ `proofValue`: The base58-btc multibase encoding (header `z`) of the
  #dfn[proof bytes]: the #dfn[signature bytes] followed by the tree salt.
/ `created` (optional): A string in the lexical space of `xsd:dateTimeStamp`
  #cite("XMLSCHEMA11-2").

The algorithms of @sec-mrk-algorithms refuse a map with any other member, such as
`expires`, `domain`, `challenge`, `nonce`, `previousProof`, `id` or `@context`. Every
issuer proof of the family thus has the purpose of an assertion and states no expiry; a
credential states its validity period with `validFrom` and `validUntil`.

#table(
  columns: (1.3fr, 2.4fr, 1.8fr),
  table.header[Signature algorithm][Signature bytes][Tree salt],
  [Ed25519], [64 bytes #cite("RFC8032")], [32 bytes],
  [Schnorr over Baby Jubjub], [64 bytes (#rref("MRK-40"))], [A field element as 32
    bytes, most significant byte first],
  [ML-DSA-44], [2420 bytes #cite("FIPS204")], [32 bytes],
)

Table 4: the proof bytes.

#rid("MRK-4")
The proof bytes #strong[MUST] have exactly the length that Table 4 gives for the member.

#rid("MRK-5")
The tree salt of a Poseidon2 member #strong[MUST] be the 32-byte encoding of an integer
below the field modulus $r$, and a processor #strong[MUST] refuse every other value.

The issuer proof carries the tree salt to the holder.
#mreq("VCQ-PRE-7") and #rref("MRK-34") govern what a presentation and a computation release
of it.

== Term encoding <sec-mrk-term>

Each of the four terms of a quad is encoded as a byte string that begins with a
#dfn[kind] byte.

#rid("MRK-7")
The term encoding $"enc"(t)$ #strong[MUST] be the following, where a #emph[framed string]
is the length in bytes of the string's UTF-8 encoding, as a 32-bit unsigned big-endian
integer, followed by those bytes.

#table(
  columns: (1.4fr, 0.6fr, 3.4fr),
  table.header[Term][Kind][Bytes after the kind byte],
  [The default graph, as a graph name], [`0x00`], [None.],
  [An IRI], [`0x01`], [The framed IRI.],
  [A blank node], [`0x02`], [The framed canonical label, which is the label after `_:`.],
  [A literal], [`0x03`], [The framed lexical form, the framed datatype IRI, the framed
    language tag, and the 31 bytes of the comparison key (@sec-mrk-keys). The language tag
    of a literal that has none is the empty string.],
)

Table 5: term encodings.

The datatype IRI of a literal with a language tag is
`http://www.w3.org/1999/02/22-rdf-syntax-ns#langString`. Language tags are in lower case
(@sec-mrk-transformation). $"enc"'(t)$ denotes $"enc"(t)$ with the comparison key removed;
for every term other than a literal the two are equal.

#rid("MRK-8")
A processor #strong[MUST] refuse a quad that contains a triple term, a literal with a base
direction, or a string of more than $2^32 - 1$ bytes.

== Comparison keys <sec-mrk-keys>

=== What a comparison key is <sec-mrk-key-what>

This section is non-normative.

RDF gives a literal as a lexical form, which is a string, together with a datatype. The
value is what the string denotes, and several strings denote one value: `"18"`, `"+18"`
and `"018"` of type `xsd:integer` and `"18.0"` of type `xsd:decimal` all denote eighteen.
A filter such as `FILTER(?age >= 18)` compares values, so its evaluation starts with the
parsing of lexical forms.

A comparison key is the outcome of that parsing, written as a number of fixed width. Its
first byte, the key class, says what kind of value the literal has and whether the key
represents it. The 30 bytes that follow, the payload, hold the value as an unsigned
integer, shifted so that negative values are below positive ones. Within each of the
classes `0x01` to `0x06` and `0x08`, the order of two payloads is the order of the two
values, and equal payloads mean equal values.

#table(
  columns: (2fr, 0.7fr, 2.3fr),
  table.header[Literal][Class][Payload],
  [`"18"^^xsd:integer`], [`0x01`], [$18 dot 10^18 + 2^239$],
  [`"018"^^xsd:integer`], [`0x01`], [$18 dot 10^18 + 2^239$],
  [`"18.0"^^xsd:decimal`], [`0x01`], [$18 dot 10^18 + 2^239$],
  [`"17.5"^^xsd:decimal`], [`0x01`], [$175 dot 10^17 + 2^239$],
  [`"2026-06-01T00:00:00Z"^^xsd:dateTime`], [`0x03`], [first 8 bytes:
    $1780272000000 + 2^63$, the milliseconds since 1970 plus an offset],
  [`"1e2"^^xsd:double`], [`0x02`], [first 8 bytes: the bits of the binary64 value 100,
    with the sign bit set],
  [`"NaN"^^xsd:double`], [`0x7F`], [zero: a valid value without a place in the order],
  [`"chat"@fr`], [`0x00`], [zero: a literal that the keys leave to its lexical form],
)

Table 6: examples of comparison keys.

When `?age` is bound to the first literal of Table 6, the filter above becomes one
comparison of two integers: the payload of the literal's key against the payload of the
key of the constant `18`. The parsing happens in the key check of #rref("MRK-9"): the
computation derives the key from the lexical form and requires that it equals the key in
the leaf. A computation that checks the key of a literal once can read the checked key
in every later comparison of that literal. A comparison is this short when both keys have one class among those that
represent a value. For keys of two classes, such as a decimal and a double, and for the
classes `0x00` and `0x7F`, the computation works from the lexical forms or refuses the
query (#rref("MRK-13")).

A key has 31 bytes so that it is below $2^248$ and fits in one element of the field of
@sec-mrk-poseidon, whose modulus is above $2^253$. A circuit compares two keys as
integers below $2^248$.

=== Classes and payloads <sec-mrk-key-classes>

The #dfn[extended key profile] is Table 7 as written. The #dfn[base key profile] is
Table 7 with one change: a literal of type `xsd:date`, and a literal of a datatype derived
from `xsd:integer`, has class `0x00`.

#rid("MRK-10")
The comparison key of a literal #strong[MUST] be 31 bytes: the class byte, then the
payload of 30 bytes, as the first matching row of Table 7 gives them under the key profile
of the member (Table 2). Where a row gives the payload as a number in a stated count of
bytes, the number #strong[MUST] be written as an unsigned integer, most significant byte
first. A payload of fewer than 30 bytes occupies the first bytes of the payload, and the
bytes after it #strong[MUST] be zero.

#table(
  columns: (0.6fr, 2.2fr, 2.8fr),
  table.header[Class][Literal][Payload],
  [`0x01`], [A valid `xsd:decimal` or `xsd:integer`, or a valid literal of a built-in
    datatype derived from `xsd:integer`, with at most 18 fractional digits after
    trailing zeros are removed and with $abs(v) dot 10^18 < 2^239$ for its value $v$.],
    [$v dot 10^18 + 2^239$ as 30 bytes.],
  [`0x02`], [A valid `xsd:double` or `xsd:float` other than `NaN`.], [8 bytes. The lexical
    form of an `xsd:double` is rounded to the nearest binary64 value of #cite("IEEE754"),
    ties to even. The lexical form of an `xsd:float` is rounded to the nearest binary32
    value, ties to even, and that value is written as binary64. Negative zero is replaced
    by positive zero. The payload is the 64 bits of the value with every bit inverted when
    the sign bit is set, and with the sign bit set otherwise.],
  [`0x03`], [A valid `xsd:dateTime` with a timezone, a year from `0001` to `9999`, a time
    before `24:00:00`, and at most three fractional digits of the second after trailing
    zeros are removed.], [8 bytes: the milliseconds from `1970-01-01T00:00:00Z` to the
    instant, plus $2^63$.],
  [`0x04`], [A valid `xsd:dateTime` without a timezone that meets the other conditions of
    class `0x03`.], [As class `0x03`, with the local time read as UTC.],
  [`0x05`], [A valid `xsd:boolean`.], [1 byte: `0x01` for `true` and `1`, `0x00` for
    `false` and `0`.],
  [`0x06`], [An `xsd:string` of at most 30 bytes in UTF-8 that contains no U+0000.], [The
    bytes of the lexical form.],
  [`0x07`], [Any other `xsd:string`.], [The first 30 bytes of the lexical form.],
  [`0x08`], [A valid `xsd:date` without a timezone and with a year from `0001` to
    `9999`.], [8 bytes: the days from `1970-01-01` to the date, plus $2^63$.],
  [`0x7F`], [Any other valid literal of the datatypes above, for example a decimal with 19
    fractional digits, `NaN`, a date-time in the year `10000` or a date with a
    timezone.], [All zero.],
  [`0x00`], [Any other literal: one with a language tag, one of another datatype, or one
    whose lexical form is invalid for its datatype.], [All zero.],
)

Table 7: classes and payloads of the extended key profile.

A lexical form is #emph[valid] when it is, character for character, in the lexical space
of its datatype in #cite("XMLSCHEMA11-2")\; every string is a valid `xsd:string`. A literal
of a datatype derived from `xsd:integer` is valid when, in addition, its value lies in the
value space of that datatype. Those datatypes are `xsd:nonPositiveInteger`,
`xsd:negativeInteger`, `xsd:long`, `xsd:int`, `xsd:short`, `xsd:byte`,
`xsd:nonNegativeInteger`, `xsd:unsignedLong`, `xsd:unsignedInt`, `xsd:unsignedShort`,
`xsd:unsignedByte` and `xsd:positiveInteger`. Dates follow the proleptic Gregorian
calendar. The payload of class `0x01` for the lexical form `-0` is that of zero. Class
`0x06` orders strings by code point, which is the order of their UTF-8 bytes.

#rid("MRK-11")
In Hashing (@sec-mrk-hashing), the members `eddsa-sha256-merkle-2026` and
`schnorr-poseidon2-merkle-2026` #strong[MUST] apply the #dfn[legacy timezone reading]: a
timezone written as `Z` followed by `hh:mm` is read as the offset `+hh:mm`, and a lexical
form of `xsd:dateTime` or `xsd:date` with such a timezone counts as valid for Table 7.
The other members read timezones as #cite("XMLSCHEMA11-2") defines them.

The two identifiers were published with this reading, and it decides the leaf of a
literal with such a timezone.

=== Using keys <sec-mrk-key-use>

The requirements of this section bind the computation of a proof method.

#rid("MRK-9")
A computation #strong[MUST] obtain the value of a literal in one of two ways: from its
lexical form and datatype, or from its comparison key after the #dfn[key check]. The key
check derives the class and the payload from the literal's lexical form and datatype by
Table 7, under the member's key profile and with timezones as #cite("XMLSCHEMA11-2")
defines them, and requires that they equal the key in the literal's term encoding. For a
term that has no leaf, such as a constant of the query or a computed value, the key is the
one that Table 7 gives under the key profile that the proof method specification names.
When the key check fails, the computation #strong[MUST NOT] use the key.

#rid("MRK-12")
A computation #strong[MUST] compare two comparison keys as values only when their classes
are equal. The order of index keys and the selectors of @sec-mrk-partial compare keys as
integers across classes, and that order decides no comparison of values. For two literals whose keys have one class among `0x01` to `0x06`, the comparison
of the payloads as unsigned integers gives the outcome of the operators `=`, `!=`, `<`,
`>`, `<=` and `>=` of #cite("SPARQL12-QUERY") on the two literals. For class `0x08` it
gives the outcome that Definition 2 of #msec("sec-answers") assigns to those operators on
two `xsd:date` literals.

#rid("MRK-13")
Two keys of class `0x07` with different payloads have the order of their payloads. In
every other case, namely equal payloads of class `0x07`, a key of class `0x00` or `0x7F`,
keys of different classes, a failed key check, and operations other than the six
operators, a computation #strong[MUST] either evaluate as Definition 2 of
#msec("sec-answers") defines, from the lexical forms, datatypes and language tags, or
refuse the case as its proof method specification declares (#mreq("VCQ-ANS-6")).

#rid("MRK-14")
A computation #strong[MUST] decide whether two terms are the same RDF term, as
`sameTerm`, joins and `DISTINCT` require, from the kind and from the IRI, the blank node
label, or the lexical form, datatype and language tag. Blank nodes of two credentials
are different terms under every label, as the renaming of Definition 1
(#msec("sec-input")) fixes. A function with its own rules on the compatibility of its
arguments, such as `STRSTARTS`, #strong[MUST] apply those rules before it reads a key.

The literals `"1"^^xsd:integer` and `"1.0"^^xsd:decimal` have one key and are two terms.
The graph names $g_i$ of Definition 1 are blank nodes that are also subjects of
verified-issuer triples; the proof method defines the values that stand for them
(#mreq("VCQ-DAT-2")). `vcq:verifiedIssuers` is an IRI, the same term as that IRI in a
leaf.

=== Why the key is in the leaf <sec-mrk-key-leaf>

This section is non-normative.

The comparison key is the last component of a literal's term encoding (Table 5), and a
quad hash covers the term encodings of its four terms. Through the leaf and the root,
the signed message therefore fixes one key for each literal of the credential, and the
issuer's signature covers it.

This has three effects.

- Every party that computes a leaf supplies the key: the issuer in Create Proof, the
  holder in Verify Proof, and an opening. A leaf computed with another key has another
  digest, unless the hash collides, and leads to another signed message, under which the
  signature check fails. All parties thus work with the key that the issuer computed.
- The rules that give a key are part of the member. A change to Table 7, such as a new
  class, changes leaves and takes a new identifier, which is why the two key profiles
  have different identifiers.
- A term is authenticated with its key. The Poseidon2 profile hashes the key beside a
  digest of the rest of the term, the term identity (#rref("MRK-20")), which is all that
  a join reads.

The signature shows that the issuer attached the key. That the key is the one of Table 7
follows from the signed lexical form: Verify Proof recomputes every key for the holder,
and a computation derives a key from the lexical form, in the key check
(#rref("MRK-9")), before it compares by it. A comparison inside a method proof is correct
through that check, with the key in the leaf or without it. Whether the leaves of the
provisional member cover the key is Issue 1 (@sec-mrk-index).

== SHA-256 profiles and their signed message <sec-mrk-sha>

In this section SHA-256 is the function of #cite("FIPS180-4"), `name` is the member's
identifier in ASCII, and strings in double quotes are ASCII. The comparison keys inside
$"enc"$ are those of the member's key profile. Digests are compared as 32-byte unsigned
big-endian integers.

#rid("MRK-15")
In the #dfn[original SHA-256 profile], the quad hash of a quad #strong[MUST] be

```
q = SHA-256(0x00 || enc(s) || enc(p) || enc(o) || enc(g))
```

the quads #strong[MUST] be placed in strictly increasing order of their quad hashes, and
the leaf at each position #strong[MUST] be the quad hash.

#rid("MRK-16")
In the #dfn[salted SHA-256 profile], the quads #strong[MUST] be placed in strictly
increasing order of their quad hashes, and the leaf at position $i$ #strong[MUST] be
computed from the tree salt `salt` as

```
q_i    = SHA-256(name || "/quad" || 0x00 || enc(s) || enc(p) || enc(o) || enc(g))
salt_i = HMAC-SHA-256(key = salt, data = name || "/leaf-salt" || 0x00 || u32(i))
leaf_i = SHA-256(name || "/leaf" || 0x00 || q_i || salt_i)
```

with HMAC as #cite("RFC2104") defines it.

#rid("MRK-17")
In both profiles, the number of quads $n$ #strong[MUST] satisfy $1 <= n < 2^32$. The
sequence of leaves #strong[MUST] be extended with leaves of 32 zero bytes to the least
power of two that is at least $n$. Each inner node #strong[MUST] be
`SHA-256(0x01 || left || right)`. The Merkle root is the one node that remains, and the
root of a tree with one leaf is that leaf.

The bytes `0x00` and `0x01` give a quad hash of the original profile and an inner node
different inputs, as in #cite("RFC6962").

#rid("MRK-18")
The signed message of a SHA-256 member #strong[MUST] be the 32 bytes

```
SHA-256(name || 0x00 || salt || u32(n) || root || c)
```

where `c` is the SHA-256 digest of the canonical proof configuration (@sec-mrk-config).


== Poseidon2 profile <sec-mrk-poseidon>

The Poseidon2 profile computes over the #dfn[field] of integers modulo

$ r = 21888242871839275222246405745257275088548364400416034343698204186575808495617, $

the order of the group of the curve BN254. A #dfn[field element] is an integer from 0 to
$r - 1$. As bytes it is written in 32 bytes, most significant byte first. Field elements
are compared as integers.

#rid("MRK-19")
The hash $P(a_1, ..., a_m)$ of $m >= 1$ field elements #strong[MUST] be computed as
follows. Let $pi$ be the Poseidon2 permutation of #cite("POSEIDON2") on four field
elements, with the S-box $x^5$, 8 external and 56 internal rounds, and the matrices and
round constants of the function `poseidon2_permutation` of #cite("NOIR").

+ Let the state be $(0, 0, 0, m dot 2^64)$.
+ For each complete group of three inputs, in order: add the three inputs to the first
  three elements of the state, and replace the state by $pi$ of the state.
+ If one or two inputs remain: add them to the first elements of the state, and replace
  the state by $pi$ of the state.
+ Return the first element of the state.

For a byte string $b$ of $ell$ bytes and a field element $d$, $B(d, b)$ #strong[MUST] be
$P(d, ell, c_1, ..., c_k)$, where the $c_j$ are the consecutive groups of 31 bytes of $b$,
each read as an unsigned big-endian integer, and the last group has the bytes that remain.

The fourth element of the state takes no input, and its first value, $m dot 2^64$, keeps
inputs of different lengths apart. @sec-mrk-vec-poseidon gives one value of $pi$.

A #dfn[domain] is the unsigned big-endian integer of an 8-byte ASCII label. The profile
uses `MS26TERM`, `MS26TYPE`, `MS26LANG`, `MS26QUAD`, `MS26SALT`, `MS26LEAF`, `MS26NODE`,
`MS26SUIT`, `MS26META` and `MS26MESG`; below, a label stands for its integer.

#rid("MRK-20")
For an IRI, a blank node or a literal $t$ with kind byte $kappa$, and with $k(t)$ the
comparison key of a literal read as a 31-byte unsigned big-endian integer and 0 for
another term, the #dfn[term hash] and the #dfn[term identity] #strong[MUST] be

$ "encF"(t) = P(kappa, B("MS26TERM", "enc"'(t)), k(t)) quad "and" quad
  "id"(t) = P(kappa, B("MS26TERM", "enc"'(t))). $

For the default graph as a graph name, both values #strong[MUST] be
$P(0, B("MS26TERM", mono("0x00")), 0)$. The #dfn[datatype identifier] of a literal is
$B("MS26TYPE", dot)$ of its datatype IRI, and its #dfn[language identifier] is
$B("MS26LANG", dot)$ of its language tag, which is the empty string for a literal that
has none.

Two terms of one credential with equal term identities are the same RDF term, or the pair
is a collision of $P$. Blank nodes of two credentials are different terms even under one
label and one term identity (#rref("MRK-14")); #msec("sec-input") defines how a dataset
keeps them apart.

#rid("MRK-21")
The quads #strong[MUST] be placed in strictly increasing order of their quad hashes, with
$1 <= n < 2^32$, and the tree #strong[MUST] be built from the tree salt $sigma$, a field
element, as follows:

$ q_i &= P("MS26QUAD", "encF"(s), "encF"(p), "encF"(o), "encF"(g)) \
  sigma_i &= P("MS26SALT", sigma, i) \
  "leaf"_i &= P("MS26LEAF", q_i, sigma_i) \
  "node" &= P("MS26NODE", "left", "right") $

The sequence of leaves is extended with the field element 0 to the least power of two
that is at least $n$, and the root of a tree with one leaf is that leaf.

#rid("MRK-22")
The signed message of `schnorr-poseidon2-merkle-2026` #strong[MUST] be the 32 bytes of the
field element

$ m = P("MS26MESG", "suite", sigma, n, "root", c_1, c_0, "meta"), $

where $"suite"$ is $B("MS26SUIT", dot)$ of the member's identifier in ASCII; $c_1$ and
$c_0$ are the first and the last 16 bytes of the SHA-256 digest of the canonical proof
configuration, each read as an unsigned big-endian integer; and

$ "meta" = P("MS26META", e_"created", e_"key", e_"method"). $

Here $e_"created"$ is the term hash of the literal that is the object of the `created`
quad of the canonical proof configuration, and $e_"method"$ is the term hash of the IRI
that is the object of its `verificationMethod` quad (#rref("MRK-30")). $e_"created"$ is 0
when the configuration has no `created` quad. $e_"key"$ is the term hash of the `xsd:string` literal whose lexical form
is the Multikey encoding of the public key that verifies the signature.


The value $"meta"$ binds the creation time, the verification method and the key to the
signed message as term hashes. A computation that is given those three terms recomputes
$"meta"$ and so reads them without the proof configuration (#rref("MRK-52")). The literal
of $e_"key"$ is built from the key for this purpose. A `sec:publicKeyMultibase` value in a
credential graph, such as the holder key of #mreq("VCQ-CHK-3"), is another term: a literal
with the datatype `sec:multibase`, which has the key class `0x00`.

=== Schnorr signature over Baby Jubjub <sec-mrk-schnorr>

Baby Jubjub #cite("BABYJUBJUB") is used in the form $x^2 + y^2 = 1 + d x^2 y^2$ over the
field, with

#table(
  columns: (0.4fr, 4fr),
  [$d$], [`9706598848417545097372247223557719406784115219466060233080913168975159366771`],
  [$G_x$], [`19698561148652590122159747500897617769866003486955115824547446575314762165298`],
  [$G_y$], [`19298250018296453272277890825869354524455968081175474282777126169995084727839`],
  [$L$], [`2736030358979909402780800718157159386076813972158567259200215660948447373041`],
)

The points of the curve form a group with the neutral point $(0, 1)$ and the addition
law

$ (x_1, y_1) + (x_2, y_2) = ((x_1 y_2 + y_1 x_2) / (1 + d x_1 x_2 y_1 y_2),
  (y_1 y_2 - x_1 x_2) / (1 - d x_1 x_2 y_1 y_2)), $

computed in the field. For an integer $k >= 0$ and a point $Q$, $k Q$ is the sum of $k$
copies of $Q$. The point $G = (G_x, G_y)$ generates a subgroup of prime order $L$: its
multiples are $L$ points, and $L G$ is the neutral point. The whole group has 8 times as
many points. A point $Q$ lies in the subgroup exactly when $L Q$ is the neutral point,
and for such a point $k Q$ depends on $k$ modulo $L$ alone. A private key is an integer
$a$ with $0 < a < L$, and its public key is $A = a G$.


#rid("MRK-23")
A signature on a field element $m$ #strong[MUST] be a pair $(R, s)$ with $R = k G$ for
an integer $k$ with $0 < k < L$, the #emph[nonce], and with $s = k + e a mod L$, where

$ e = P(mono("0x5a4b5349475f4331"), R_x, R_y, A_x, A_y, m) mod L. $

A signer #strong[MUST] keep the nonce secret and #strong[MUST] obtain it in one of two
ways: by a uniform draw from the integers 1 to $L - 1$ with a cryptographically secure // privacy-claims-allow: a requirement on the random generator, not a claim about the scheme
generator, new for every signature, or as the output of a pseudorandom function keyed with
the private key and applied to the message. A verifier #strong[MUST] accept exactly when
$A$ passes the key validity rule (#rref("MRK-3")), $R$ is a point of the curve in the
subgroup of order $L$ and differs from $(0, 1)$, $s < L$, and $s G = R + e A$.

#rid("MRK-40")
The signature bytes #strong[MUST] be 64 bytes: the 32 bytes of $R_y$, least significant
byte first, with the most significant bit of the last byte set exactly when
$R_x > r - R_x$; then $s$ as 32 bytes, least significant byte first. A processor
#strong[MUST] decode them as follows and refuse the bytes when a step fails.

+ Let $b$ be the most significant bit of byte 31. Let $y$ be the integer of bytes 0 to 31,
  least significant byte first, with that bit cleared. Require $y < r$.
+ Let $u = (1 - y^2) / (1 - d y^2)$ in the field. Require that $u$ has a square root, and
  let $x$ be the root with $x <= r - x$.
+ If $b$ is 1, replace $x$ by $r - x$. Let $R = (x, y)$.
+ Let $s$ be the integer of bytes 32 to 63, least significant byte first. Require $s < L$.


== Indexed Poseidon2 member <sec-mrk-index>

The member `schnorr-poseidon2-merkle-pos-2026` is provisional and at risk: its code is in
a change under review, at commit `eb5821f3c92f` of the sparq repository, which is not yet
part of the commit of the status section, and its identifier becomes
final together with Issue 1. It uses the functions of @sec-mrk-poseidon, the extended key
profile, and two trees over the same $n$ quads. The second tree sorts the quads by
predicate, then by the comparison key of the object, then by object, subject and graph
name. The quads with one predicate are neighbours in it, and so, within them, are the
quads with one object and the quads whose objects have values in one interval of one key
class. The openings of @sec-mrk-partial read these neighbours, and the signed message
also covers the issuer, so that a computation that reads some of the quads can still
authorize the issuer.

#rid("MRK-58")
An issuing processor of this member #strong[MUST] refuse to issue a credential, and
Hashing #strong[MUST] fail on it, unless its canonical quads meet all of these
conditions:

+ every quad is in the default graph, and no quad has the predicate `vcq:verifiedIssuer`;
+ exactly one node has the type `cred:VerifiableCredential`, and that node has exactly one
  value of `cred:issuer`, which is an IRI, and at least one value of
  `cred:credentialSubject`;
+ no object is a literal whose comparison key has the class `0x02` or `0x7F`;
+ no two quads have equal index keys (#rref("MRK-53")).

The first two conditions are steps 4 and 5 of Convert Payload (#msec("sec-conversion")),
so a credential of this member passes those steps whichever of its quads a computation
reads. The third keeps every quad that a comparison by `<`, `<=`, `>` or `>=` with a
constant of class `0x01` or `0x08`, the comparisons of an interval (@sec-mrk-partial), can
admit inside the class of that constant: a literal of class `0x7F` has a value and no place in the order
of keys, and a literal of class `0x02` has a place outside class `0x01` while the
operators of #cite("SPARQL12-QUERY") compare its value with the values of that class, so
a range over an interval of class `0x01` would leave out a quad whose object the
comparison admits. Two different quads have different index keys, short of a collision of
$P$, so the fourth condition fails only on such a collision.

#rid("MRK-53")
The #dfn[primary tree] #strong[MUST] be the tree of #rref("MRK-21"), with the root
$"root"_0$. The #dfn[index key] of a quad $(s, p, o, g)$ is the tuple

$ ("id"(p), k(o), "id"(o), "id"(s), "id"(g)) $

of the term identities and the comparison key $k(o)$ of #rref("MRK-20"), which is 0 for an
object other than a literal. Index keys are compared as integers component by component,
from the first. The #dfn[index tree] #strong[MUST] hold the same quads in strictly
increasing order of their index keys. Its leaf at position $j$ #strong[MUST] be

$ P("MS26LEAF", q, P("MS26SALT", sigma, j)) $

for the quad hash $q$ of the quad at that position, with the padding and the inner nodes
of #rref("MRK-21")\; its root is $"root"_1$. The #dfn[issuer digest] is
$iota = B("MS26TERM", "enc"'(i))$ for the IRI $i$ that is the value of `cred:issuer` in
#rref("MRK-58"). The signed message #strong[MUST] be the 32 bytes of the field element

$ m = P("MS26MESG", "suite", sigma, n, P("root"_0, "root"_1, iota), c_1, c_0, "meta"), $

with $"suite"$ computed from the member's identifier and the other values as in
#rref("MRK-22").

The comparison key precedes the object's identity in the index key, and the first byte
of a key is its class. Within one predicate the quads are therefore ordered by class and,
inside each class from `0x01` to `0x06` and `0x08`, by the value of the object, so the
quads whose objects lie in one interval of values of one class are neighbours. The issuer
digest is the inner digest of the issuer's term identity and term hash,
$"id"(i) = P(1, iota)$ and $"encF"(i) = P(1, iota, 0)$ for the kind byte 1 of an IRI, so
a computation that holds $iota$ computes both without opening the quad that states the
issuer.

The signed message states, through the member's identifier, that the index tree is sorted
by index key over all $n$ quads. Verify Proof recomputes the tree and so checks the order
for the holder. A verifier that accepts a range opening takes the order on the issuer's
word, as it takes the number $n$ (@sec-mrk-partial).

#issue(1)[
  The term hash of this member is that of #rref("MRK-20"), which covers the comparison
  key, as in `schnorr-poseidon2-merkle-2026`, and the change under review keeps it.
  Whether it stays so is open. Under the alternative the term hash equals the term
  identity, the key leaves the leaf, and a new key class needs no new identifier; a
  computation derives keys by #rref("MRK-9") in both cases, and the index key holds
  $k(o)$ in both. A decision, followed by test vectors for the member, closes this issue.
]

= Algorithms <sec-mrk-algorithms>

#rid("MRK-41")
A processor #strong[MUST] return, for given inputs, a result that the steps of the
algorithm permit. Where a step draws a value, such as the tree salt or a nonce, or applies
a limit of the processor, every value that the step permits gives a permitted result.
"Require" in a step means that the step fails when the condition is false. A failing step
raises the error that its algorithm names. An error ends the algorithm and every algorithm
that called it, with that error; step 3 of Verify Proof states the one exception. Where
Proof Configuration performs steps of Transformation, a failure raises the error of Proof
Configuration. Errors carry the types of #cite("VC-DATA-INTEGRITY"), section 4.7.

== Instantiate Cryptosuite <sec-mrk-instantiate>

#rid("MRK-42")
Input: `options` (a map). Output: `cryptosuite` (a struct).

+ Let `cryptosuite` be an empty struct.
+ If `options.type` differs from `DataIntegrityProof`, or `options.cryptosuite` is other
  than the identifier of a member that the processor implements, return `cryptosuite`.
+ Set `cryptosuite.createProof` to Create Proof and `cryptosuite.verifyProof` to Verify
  Proof, each for that member. A processor that lacks Create Proof sets `createProof` to
  an algorithm that raises `PROOF_GENERATION_ERROR`, and one that lacks Verify Proof sets
  `verifyProof` to an algorithm that raises `PROOF_VERIFICATION_ERROR`.
+ Return `cryptosuite`.

== Create Proof <sec-mrk-create>

#rid("MRK-43")
Inputs: `unsecuredDocument` (a map); `options` (a map of proof options). Output: a data
integrity proof (a map). Error: `PROOF_GENERATION_ERROR`; Transformation raises
`PROOF_TRANSFORMATION_ERROR`.

+ Require that `options` has exactly the members `type`, `cryptosuite`,
  `verificationMethod` and `proofPurpose`, and optionally `created`, with the values that
  #rref("MRK-39") gives them.
+ Let `keyPair` be the key pair of the verification method that
  `options.verificationMethod` identifies. Require that the processor holds its private
  key, and that its public key, `publicKey`, is a key of the member's signature algorithm
  and passes #rref("MRK-3").
+ Let `proofConfig` be the output of Proof Configuration (@sec-mrk-config) for
  `unsecuredDocument` and `options`.
+ Let `quads` be the output of Transformation (@sec-mrk-transformation) for
  `unsecuredDocument` and `options`.
+ Let `salt` be a new tree salt (#rref("MRK-26")): 32 bytes for a SHA-256 member, a field
  element for a Poseidon2 member. Require that the random source delivers it.
+ Let `message` be the output of Hashing (@sec-mrk-hashing) for `quads`, `proofConfig`,
  `salt` and `publicKey`.
+ Let `proofBytes` be the output of Proof Serialization (@sec-mrk-serialization) for
  `message`, `salt` and `keyPair`.
+ Return a copy of `options` with the added member `proofValue`, the base58-btc multibase
  encoding of `proofBytes`.

#rid("MRK-26")
An issuing processor #strong[MUST] draw the tree salt of each credential uniformly at
random from all values of its type, with a cryptographically secure generator, and // privacy-claims-allow: a requirement on the random generator, not a claim about the scheme
#strong[MUST] use it for that credential alone.

== Verify Proof <sec-mrk-verify>

#rid("MRK-44")
Inputs: `securedDocument` (a map); `publicKey` (a public key, optional). Output: a
verification result, a struct with the items `verified` (a boolean), `verifiedDocument`
(a map or null), `signedMessage` and `signatureValue` (byte strings, or null). Error:
`PROOF_VERIFICATION_ERROR`.

+ If `securedDocument.proof` is absent or is other than one map, raise
  `PROOF_VERIFICATION_ERROR`.
+ Let `unsecuredDocument` be a copy of `securedDocument` with `proof` removed, and let
  `proofOptions` be a copy of `securedDocument.proof` with `proofValue` removed.
+ Perform steps 4 to 11. If Transformation raises an error, or the conversion in step 4
  of Proof Configuration fails, raise `PROOF_TRANSFORMATION_ERROR`. If a step fails in
  another way, return a verification result with `verified` false and the other items
  null.
+ Require that `securedDocument.proof` meets #rref("MRK-39"): it has the listed members
  and no other, its `proofPurpose` is `assertionMethod`, and it has no `expires`.
+ Let `proofBytes` be the bytes that `securedDocument.proof.proofValue` encodes in
  base58-btc multibase. Require #rref("MRK-4") and #rref("MRK-5"). Let `signature` be the
  signature bytes and `salt` the tree salt.
+ If `publicKey` is absent, run the Retrieve Verification Method algorithm of
  #cite("CID"), section 3.3, with `proofOptions.verificationMethod`, the verification
  relationship `assertionMethod` and the processor's dereferencing options. Require that
  it returns a Multikey, and let `publicKey` be the key that its `publicKeyMultibase`
  encodes by Table 3.
+ Require that `publicKey` is a key of the member's signature algorithm and passes
  #rref("MRK-3").
+ Let `quads` be the output of Transformation for `unsecuredDocument` and `proofOptions`.
+ Let `proofConfig` be the output of Proof Configuration for `unsecuredDocument` and
  `proofOptions`.
+ Let `message` be the output of Hashing for `quads`, `proofConfig`, `salt` and
  `publicKey`.
+ Require that Signature Verification (@sec-mrk-verification) for the member, `message`,
  `signature` and `publicKey` returns true.
+ Return a verification result with `verified` true, `verifiedDocument` set to
  `unsecuredDocument`, `signedMessage` set to `message` and `signatureValue` set to
  `signature`.

#rid("MRK-27")
A verifying processor #strong[MUST] perform steps 4, 5 and 7 before step 8.

Step 2 of #msec("sec-profile-merkle") is this algorithm with the key of `keyFor` as
`publicKey`, and its step 3 reads `signedMessage` and `signatureValue` from the result.
On a supplied `publicKey` the algorithm tests the key's type and validity alone; its
relation to `verificationMethod` and to the issuer is the caller's
(#msec("sec-issuer-auth")).

== Transformation <sec-mrk-transformation>

#rid("MRK-45")
Inputs: `unsecuredDocument` (a map); `options` (a map). Output: the canonical quads, a
set. Error: `PROOF_TRANSFORMATION_ERROR`.

+ Require that `options.type` is `DataIntegrityProof` and `options.cryptosuite` is the
  member's identifier.
+ Require step 1 of Convert Payload (#msec("sec-conversion")) for `unsecuredDocument`:
  its `@context` is an array of strings that begins with
  `https://www.w3.org/ns/credentials/v2`, and the processor holds a fixed copy of every
  context that the array names. Convert the document to an RDF dataset with
  the options of step 2 of Convert Payload.
+ Require that the conversion is lossless (#mreq("VCQ-DOC-5")).
+ Replace every language tag in the dataset by its lower-case form.
+ Require that every quad of the dataset passes #rref("MRK-8").
+ Canonicalize the dataset with RDFC-1.0 #cite("RDF-CANON") and SHA-256, within the
  limits of #rref("MRK-28").
+ Return the quads of the canonical dataset.

#rid("MRK-28")
In this algorithm and in @sec-mrk-config, a processor #strong[MUST] enforce a limit of its
own choice on each of the following: the number and the total size of the contexts; the
members and array elements of the document, or its bytes where the processor receives
bytes; the length of `proofValue`; the distinct quads of the converted dataset; the bytes
of the canonical N-Quads; the calls of the Hash N-Degree Quads algorithm of
#cite("RDF-CANON")\; and the permutations that those calls try. It #strong[MUST] raise the
error of the algorithm when a limit is exceeded, and #strong[MUST NOT] refuse for its size
an input that is within the limits of its conformance claim.

#issue(2)[
  RDFC-1.0 hashes quads in the N-Quads form of its Appendix A, and this document requires
  that form for every member. The repository's code for `eddsa-sha256-merkle-2026` and
  `schnorr-poseidon2-merkle-2026` uses an earlier form that escapes some characters
  differently, among them U+FFFE and U+FFFF. For a credential with such a character next
  to blank nodes, the two forms can give different canonical labels and so different
  signed messages. Either that code moves to Appendix A, or a later draft specifies the
  earlier form for the two identifiers. A decision with test vectors closes this issue.
]

== Hashing <sec-mrk-hashing>

#rid("MRK-46")
Inputs: `quads` (the canonical quads); `proofConfig` (the canonical proof configuration,
a byte string); `salt` (the tree salt); `publicKey`. Output: the signed message, 32
bytes. Error: `PROOF_GENERATION_ERROR`.

+ For each quad, compute the term encodings of @sec-mrk-term with the comparison keys of
  the member's key profile (#rref("MRK-10"), #rref("MRK-11")).
+ Require that the number of quads is in the range of the member's hash profile. Compute
  the quad hashes and place the quads in their order. Require that the order is strict.
+ Compute the leaves and the Merkle root: #rref("MRK-15") or #rref("MRK-16") with
  #rref("MRK-17") for a SHA-256 member, #rref("MRK-21") for a Poseidon2 member. For the
  indexed member, also require the conditions of #rref("MRK-58"), order the quads by
  index key, and compute $"root"_1$ and the issuer digest (#rref("MRK-53")).
+ Return the signed message of #rref("MRK-18"), or of #rref("MRK-22") or #rref("MRK-53")
  with `publicKey` as the key of $e_"key"$.

== Proof Configuration <sec-mrk-config>

#rid("MRK-47")
Inputs: `unsecuredDocument` (a map); `options` (a map). Output: the canonical proof
configuration, a byte string. Error: `PROOF_GENERATION_ERROR`.

+ Let `proofConfig` be a copy of `options`.
+ Require that `proofConfig` has exactly the members `type`, `cryptosuite`,
  `verificationMethod` and `proofPurpose`, and optionally `created`, with the values that
  #rref("MRK-39") gives them.
+ Set `proofConfig.@context` to `unsecuredDocument.@context`.
+ Convert `proofConfig` to a canonical dataset by steps 2 to 6 of Transformation.
+ Let `canonicalProofConfig` be the canonical N-Quads of that dataset, as UTF-8.
+ Require #rref("MRK-29") and #rref("MRK-30").
+ Return `canonicalProofConfig`.

#rid("MRK-29")
The canonical proof configuration #strong[MUST] contain exactly one quad with the
predicate `sec:cryptosuite`. The object of that quad #strong[MUST] be the literal with
the member's identifier as lexical form and the datatype `sec:cryptosuiteString`. The
configuration #strong[MUST] contain no quad with the predicate `sec:proofValue`.

#rid("MRK-30")
The canonical proof configuration #strong[MUST] consist of exactly the following quads,
all in the default graph and with one blank node as subject: the quad of #rref("MRK-29")\;
one with the predicate `rdf:type` and the object `sec:DataIntegrityProof`; one with the
predicate `sec:verificationMethod` and an IRI as object; one with the predicate
`sec:proofPurpose` and the object `sec:assertionMethod`; and at most one with the
predicate `http://purl.org/dc/terms/created`, whose object is a literal with the datatype
`xsd:dateTime` and a lexical form in the lexical space of `xsd:dateTimeStamp`. In Proof
Configuration, the IRI #strong[MUST] be `proofConfig.verificationMethod`, and the
`created` quad #strong[MUST] be present exactly when `proofConfig.created` is, with its
value as lexical form.

The first context of the document defines the members of a data integrity proof as
protected terms with these IRIs, so a later context that defines one again makes the
conversion fail.

== Proof Serialization <sec-mrk-serialization>

#rid("MRK-48")
Inputs: `message` (the signed message); `salt` (the tree salt); `keyPair`. Output: the
proof bytes. Error: `PROOF_GENERATION_ERROR`.

+ Sign `message` with the private key of `keyPair` and the member's signature algorithm:
  Ed25519 in its pure variant #cite("RFC8032")\; the algorithm of #rref("MRK-23"), with
  `message` read as a field element and the signature encoded by #rref("MRK-40")\; or
  ML-DSA-44 in its pure variant with an empty context string #cite("FIPS204"). Require
  that signing succeeds.
+ Return the signature bytes followed by `salt` (Table 4).

== Signature Verification <sec-mrk-verification>

#rid("MRK-49")
Inputs: the member; `message` (a byte string); `signature` (a byte string); `publicKey`.
Output: a boolean.

+ If `message` has another length than 32 bytes, `signature` has another length than
  Table 4 gives or, for a Poseidon2 member, fails the decoding of #rref("MRK-40"), or
  `publicKey` is other than a key of the member's signature algorithm that passes
  #rref("MRK-3"), return false.
+ Return the outcome of the member's signature verification of `signature` over
  `message` under `publicKey`: #rref("MRK-31") for Ed25519; #rref("MRK-40") and
  #rref("MRK-23") for a Poseidon2 member, with `message` read as a field element and
  false when it is at or above $r$; ML-DSA.Verify of #cite("FIPS204") with an empty
  context string.

The check of a revealed signature record in #msec("sec-alg-records") is this algorithm
with the member that the record's `cryptosuite` names, its `signedMessage`, its
`signatureValue` and the key that the step takes.

#rid("MRK-31")
Ed25519 verification #strong[MUST] proceed as follows, in the notation of
#cite("RFC8032"), section 5.1.7, for the signature bytes $R || S$. Return false when
$S >= L$, when the bytes of $R$ fail to decode to a point, or when that point has an order
of 8 or less. Let $k$ be SHA-512 of the bytes of $R$, the public key bytes and the
message, read as a little-endian integer modulo $L$. Return true exactly when the
encoding of $[S]B - [k]A$ equals the bytes of $R$.

== Whole-tree opening <sec-mrk-opening>

The #dfn[whole-tree opening] repeats Hashing inside the computation of a proof method,
for all quads of one credential.

#rid("MRK-50")
A conforming opening of a whole credential #strong[MUST] perform the following steps.
Inputs: `quads`, the $n$ quads of the credential in the order of the member's hash
profile, each term with the components of its term encoding; `salt`, the tree salt;
`publicKey`; either `config`, the canonical proof configuration as bytes, or `c`, its
SHA-256 digest (#rref("MRK-52")); for a Poseidon2 member, `created`, a literal or absent,
and `method`, an IRI; in hidden mode, `signature`. Output: `quads` and `message`, the
signed message. The computation accepts only when every step succeeds.

+ Require that `publicKey` is a key of the member's signature algorithm and passes
  #rref("MRK-3").
+ With a checked configuration, require that `config` is the canonical N-Quads of quads
  that meet #rref("MRK-29") and #rref("MRK-30"), let `c` be its SHA-256 digest and, for a
  Poseidon2 member, require that `created` and `method` are the objects of its `created`
  and `verificationMethod` quads.
+ Perform steps 1 to 3 of Hashing on `quads` in the given order, with the comparison key
  of each literal either derived by #rref("MRK-10") and #rref("MRK-11") or taken as an
  input. Require the strict order of step 2. For the indexed member, compute $"root"_1$
  and the issuer digest as step 3 of Hashing does, or take them as private inputs on the
  issuer's word (@sec-mrk-partial).
+ Compute `message` by #rref("MRK-18") with `c`, or by #rref("MRK-22") or #rref("MRK-53")
  with the halves of `c`, `publicKey`, `created` and `method`.
+ In hidden mode, require that Signature Verification for the member, `message`,
  `signature` and `publicKey` returns true. In revealed mode, make `message` a public
  input, on which the verifier service performs this step (#msec("sec-alg-records")).
+ Return `quads` and `message`.

#rid("MRK-52")
A conforming opening #strong[MUST] establish, in one of two ways, that `c` is the digest
of a canonical proof configuration that meets #rref("MRK-29") and #rref("MRK-30"), and
the proof method specification #strong[MUST] state which. With a #dfn[checked
configuration], the computation performs step 2 of #rref("MRK-50"). With an
#dfn[issuer-attested configuration], which a Poseidon2 member permits, it takes `c`,
`created` and `method` as inputs in place of that step; the proof method specification
#strong[MUST] then require that the holder service obtains `verified` true from Verify
Proof before it opens the credential, and #strong[MUST] list, among what the verifier
trusts, that the issuer signs with a conforming issuing processor alone. Where a
credential check needs the creation instant (#mreq("VCQ-CHK-7"), #mreq("VCQ-CHK-8")), a
computation #strong[MUST] read it through the comparison key of `created` after the key
check (#rref("MRK-9")); a key of another class than `0x03` is a time that the method
cannot represent, and the computation #strong[MUST] refuse the credential.

Suppose that the hash profile is collision resistant, the signature algorithm is
unforgeable, and the computation is sound. After an opening and the signature check, a
holder of the private key of `publicKey` signed a message that fixes $n$, the returned
quads with their comparison keys, and `c`; a Poseidon2 message also fixes `created`,
`method` and the key through $"meta"$. Verify Proof checks four further things for the
holder, and a verifier takes them on the issuer's word, as it takes the claims: that the
quads are the canonical form of the credential, that each leaf holds the key of its
literal, that $"meta"$ agrees with the proof configuration, and, with an issuer-attested
configuration, that the configuration has the form of #rref("MRK-30"). The key check of
#rref("MRK-9") makes a comparison independent of the second of the four.

#rid("MRK-32")
A method proof #strong[MUST] take the credential graph of an opened credential from the
quads that its openings return and from no other source. The conversion of those quads to
a credential graph and to the input dataset is steps 4 to 6 of Convert Payload
(#msec("sec-conversion")) and #msec("sec-input"). Under the path and range openings of
@sec-mrk-partial the returned quads are part of the credential graph: steps 4 and 5 hold
for the whole graph by #rref("MRK-58"), on the issuer's word, and step 6 returns the
issuer whose term identity is $P(1, iota)$ for the issuer digest $iota$
(#rref("MRK-53"), #rref("MRK-56")).

#rid("MRK-33")
A computation #strong[MUST] take every value that it uses of a term of an opened quad,
among them the kind, the term hash, the term identity, the comparison key, the datatype
identifier and the language identifier, from the one term encoding that entered the leaf.

#rid("MRK-34")
In every opening, the following #strong[MUST] be private inputs or private intermediate
values of the computation: the tree salt, the leaf salts, the quad hashes, the leaves,
the Merkle paths, every Merkle root, the number of quads, the positions that a path or
range opening reads, the length of a run, the issuer digest of the indexed member, the
canonical proof configuration, and every term encoding and comparison key, except for a
term that the result or a public input of the proof method states.

Beside the values of #rref("MRK-34"), the signed message and the signature bytes form a
second group, which the signature mode releases (#mreq("VCQ-MOD-1"), #mreq("VCQ-PRE-5"), #mreq("VCQ-PRE-7")). The public
key, the digest `c` with its halves, the creation time and the verification method form
a third group, which the proof method releases as it decides, within #mreq("VCQ-MOD-1").

#rid("MRK-51")
A proof method specification #strong[MUST] state, for each signature mode that the method
offers and each value of the second and the third group, whether the value is private, a
public input of the computation, or bound to a public input through a digest that the
verifier computes, and where the verifier obtains a public value.

For example, in revealed mode `message` is a public input that the verifier service
takes from the `signedMessage` of a revealed signature record, on which it also runs
Signature Verification.

#rid("MRK-35")
The #dfn[content value] of a credential is $n$ together with its quad hashes in
increasing order. Two credentials of one member with the same canonical quads have equal
content values, and two with equal content values have the same canonical quads or
contain a collision of the member's hash. Members differ in hash profile, key profile or
reading of timezones (#rref("MRK-11")), so equal quads under two members can have
different quad hashes. A proof method that shows #mreq("VCQ-DAT-5") for credentials of
this family #strong[MUST] compare, inside its computation, their issuers and their
content values or digests computed from those values, or #strong[MUST] admit at most one
credential of each issuer, which makes the comparison of content values unnecessary. It #strong[MUST] either admit one
member per presentation or define the comparison of two credentials of different
members.

#rid("MRK-36")
Where a proof method makes public an order of the credentials of a presentation, or a
value that depends on that order, and derives the order from values of this document, it
#strong[MUST] derive it from values that depend on the tree salt, such as the signed
messages.

== Path and range openings <sec-mrk-partial>

The openings of this section belong to the indexed member (@sec-mrk-index).

The #dfn[depth] $D$ of a tree with $n$ leaves is the least integer with $2^D >= n$. The
#dfn[Merkle path] of the leaf at position $i$ is the sequence of $D$ digests
$h_0, ..., h_(D-1)$, where $h_k$ is the sibling of the node on level $k$ that lies above
the leaf, and level 0 holds the leaves. With $n = 3$ and leaves $ell_0, ell_1, ell_2$,
the tree has the nodes $a = P("MS26NODE", ell_0, ell_1)$ and $b = P("MS26NODE", ell_2, 0)$
and the root $P("MS26NODE", a, b)$, and the Merkle path of position 2 is $(0, a)$.

#rid("MRK-54")
A #dfn[path opening] #strong[MUST] perform the following steps. Inputs: the tree, primary
or index; the tree salt $sigma$; $n$; a position $i$; a quad, each term with the
components of its term encoding; and a Merkle path. Output: a root and the quad. The
computation accepts only when every step succeeds. For a subject, a predicate or a graph
name, the kind and the digest $B("MS26TERM", "enc"'(t))$ can stand for the components of
the term encoding, as they do in the quad hash.

+ Require that $n$ and $i$ are integers with $0 <= i < n < 2^32$ and that the path has
  $D$ digests.
+ Let $v$ be $P("MS26LEAF", q, P("MS26SALT", sigma, i))$ for the quad hash $q$ of the
  quad (#rref("MRK-21")).
+ For $k$ from 0 to $D - 1$: if bit $k$ of $i$, counted from the least significant, is 0,
  replace $v$ by $P("MS26NODE", v, h_k)$; otherwise replace $v$ by $P("MS26NODE", h_k, v)$.
+ Return $v$ and the quad.

A #dfn[selector] fixes the first components of the index key and can bound the second.
It is one of: a predicate; a predicate and an interval; a predicate and an object; or a
predicate, an object and a subject. A predicate, an object and a subject stand for their
term identities, and an object also fixes its comparison key, so a selector with an
object fixes the components from the first to the third, and one with a subject also the
fourth. An #dfn[interval] $J$ has a class $c$, which is `0x01` or `0x08`, and the
integers $ell_J$ and $u_J$ that bound it, each a key of class $c$ or one beyond the keys
of that class:

- with a lower bound $>= a$ or $> a$ for a literal $a$ of class $c$, $ell_J$ is $k(a)$ or
  $k(a) + 1$, and without one it is $c dot 2^240$, the least key of class $c$;
- with an upper bound $<= b$ or $< b$ for a literal $b$ of class $c$, $u_J$ is $k(b)$ or
  $k(b) - 1$, and without one it is $(c + 1) dot 2^240 - 1$, the greatest key of class
  $c$.

A quad #emph[compares] with a selector as below, inside or above it. Compare the
components that the selector fixes, in order, with those of the quad's index key, as
integers. At the first that differs, the quad is below when its component is the smaller
and above otherwise. When all agree and the selector has an interval, the quad is below
when $k(o) < ell_J$; otherwise it is above when $k(o) > u_J$; otherwise it is inside. When
all agree and the selector has none, the quad is inside. An interval with
$ell_J > u_J$ has no quad inside. These comparisons are of integers, and they order the
keys of two classes by class; only inside one class do they follow values. Under
#rref("MRK-12"), a literal of class $c$ is inside an interval exactly when its value meets
the bounds.

#rid("MRK-55")
A #dfn[range opening] #strong[MUST] perform the following steps. Inputs: $sigma$; $n$; a
selector; integers $a$ and $l$ with $0 <= a$, $0 <= l$ and $a + l <= n$; and, for every
position $j$ from $max(a - 1, 0)$ to $min(a + l, n - 1)$, a quad and a Merkle path.
Output: a root and the #dfn[run], the quads at the positions $a$ to $a + l - 1$. The
computation accepts only when every step succeeds; $l = 0$ gives an empty run.

+ Perform the path opening in the index tree with $sigma$ and $n$ for every such
  position, and require that all of them return one root.
+ Require that the index keys at the positions read are strictly increasing in the order
  of the positions.
+ Require that every quad of the run compares inside the selector.
+ If $a > 0$, require that the quad at position $a - 1$ compares below the selector.
+ If $a + l < n$, require that the quad at position $a + l$ compares above the selector.
+ Return the root and the run. The quads at the positions $a - 1$ and $a + l$ serve the
  comparisons alone.

Where the selector fixes an object or has an interval, every comparison key $k(o)$ of a
literal that steps 2 to 5 read #strong[MUST] be the key that the key check of
#rref("MRK-9") derives from the object, at the neighbours as in the run. Where the
selector fixes the predicate alone, steps 2 to 5 read the key of the term encoding, which
the quad hash covers. The key of an object other than a literal is 0. A computation that
cannot perform the key check of such a literal refuses, and the proof method
specification lists those literals.

For example, let the index keys at the positions 0 to 4 begin with the predicate
identities 3, 5, 5, 8 and 8. For the selector of the predicate 5, $a = 1$ and $l = 2$:
the run is the quads at the positions 1 and 2, and the quads at the positions 0 and 3
enclose it. For the predicate 6, $a = 3$ and $l = 0$: the neighbours at the positions 2
and 3, with 5 below and 8 above, show that the credential has no quad with that
predicate. For the predicate 9, $a = 5$ and $l = 0$, and the one neighbour is the last
quad. Let the objects at the positions 1 and 2 be the integers 17 and 30, and let the
selector be the predicate 5 with the interval of class `0x01` for $>= 18$: then $a = 2$
and $l = 1$, the quad at position 1 compares below, and the quad at position 3 compares
above through its predicate.

#rid("MRK-56")
A computation that uses path or range openings of a credential #strong[MUST] use one
$sigma$ and one $n$ in all of them, #strong[MUST] require that all openings of one tree
return one root, and #strong[MUST] compute the signed message by #rref("MRK-53") from
$sigma$, $n$, the two roots, the issuer digest and the other inputs of #rref("MRK-50").
Each root is the value that the openings of its tree return or, for a tree without an
opening, a private input. The issuer digest is a private input from which the computation
derives the term identity and the term hash of the credential's issuer. It #strong[MUST] perform steps 1 and 5 of
#rref("MRK-50") and meet #rref("MRK-52"). Its returned quads are those of the path
openings and the runs. The selector of a range opening #strong[MUST] fix the terms that
the triple pattern under evaluation fixes for those components, and an interval
#strong[MUST] be one whose comparison the proof method applies to every solution of that
pattern. The proof method specification #strong[MUST] show that the returned quads
determine the answer, that steps 4 to 6 of Convert Payload hold, and that every
credential check over the whole credential graph holds (#mreq("VCQ-DAT-4"),
#mreq("VCQ-CHK-2")). It #strong[MUST] state how the method meets #rref("MRK-35"), whose
content value these openings leave open: by reading every quad hash against
$"root"_0$, or by admitting one credential of each issuer.

Under the assumptions of @sec-mrk-opening, a path opening whose root enters the verified
signed message shows that its quad is in that tree and so, for the primary tree, among
the $n$ quads of the credential. An opening of the index tree shows a fact about the
credential on the further condition that the index tree is sorted, holds the quads of the
primary tree and meets #rref("MRK-58"). Verify Proof checks this for the holder, and a
verifier takes it on the issuer's word, as it takes $n$. A range opening then shows that
the run is every quad that compares inside the selector: in a sorted tree these quads are
neighbours, and a neighbour below the selector and one above it, or an end of the tree,
leave no room for another. A quad that matches a triple pattern compares inside a
selector that fixes only the pattern's terms, so the run holds every match of the
pattern and, with an interval, every match whose object meets the bounds. The computation
selects the matches from the run.

= Security Considerations <sec-mrk-security>

This section is non-normative.

== What a verified issuer proof establishes <sec-mrk-sec-established>

When Verify Proof returns `verified` true, the signature verifies under `publicKey` over
the returned signed message, and that message was computed from the member's identifier,
a tree salt, the number of quads, the Merkle roots over the canonical quads of the
document, and the proof configuration, which has the form of #rref("MRK-30"). If the
signature algorithm is unforgeable, a holder of the private key signed that message.
Whether that party is an acceptable issuer is decided by the issuer policy of
#msec("sec-issuer-auth"), and status and validity by the credential checks of
#msec("sec-credential-checks").

== Security by member, classical and quantum <sec-mrk-pq>

The adversaries are those of #msec("sec-adversaries"). In Table 8, E stands for
`eddsa-sha256-merkle-2026` and `eddsa-sha256-merkle-salted-2026`, P for
`schnorr-poseidon2-merkle-2026` and the provisional
`schnorr-poseidon2-merkle-pos-2026`, and M for `mldsa44-sha256-merkle-2026`. A cell
that says "holds" names its assumption, and the step from the assumption to the property
is _assumed_ (#mreq("VCQ-MTH-6")) unless the cell cites a proof; Issue 3 lists these
steps. The rows cover the cryptosuite, and a method proof adds the properties of its
proof system.

#table(
  columns: (1.5fr, 0.5fr, 2.3fr, 2.3fr),
  table.header[Property][Members][Classical adversary][Quantum adversary],
  [Issuer authenticity: without the private key of an honestly generated pair, no party
    makes a verifying signature on a message that the key's holder has not signed], [E],
    [Holds under the hardness of discrete logarithms, with SHA-512 as a random function:
    #cite("BRENDEL-ED25519") proves unforgeability for the Ed25519 variants that it
    analyses. That the acceptance rule of #rref("MRK-31") is one of them is _assumed_.],
    [Does not hold: Shor's algorithm #cite("SHOR") computes the discrete logarithm of
    the public key, which suffices to sign.],
  [], [P], [Holds under the hardness of discrete logarithms in the subgroup of Baby
    Jubjub, with $P$ as a random function and nonces as #rref("MRK-23") requires. This
    document cites no proof for the combination.], [Does not hold, for the same reason
    #cite("SHOR").],
  [], [M], [Holds under the unforgeability of ML-DSA-44 #cite("FIPS204").], [Holds under
    the same assumption for quantum algorithms, the design target of #cite("FIPS204").],
  [Content binding: one signed message of one member fixes $n$, the sequence of quads and
    the configuration digest], [E, M], [Holds under the collision resistance of SHA-256;
    the generic search takes about $2^128$ evaluations.], [Holds under the same
    assumption for quantum algorithms. The generic search of #cite("BHT") takes about
    $2^85$ queries and a quantum memory of that order; no lower bound for SHA-256
    follows from it.],
  [], [P], [Holds under the collision resistance of $P$ as #rref("MRK-19") builds it
    (generic search: about $2^127$ evaluations) and, for the configuration digest, of
    SHA-256. #cite("POSEIDON2") gives the design of the permutation.], [As the row
    above, with about $2^85$ queries. This document cites no quantum cryptanalysis of
    Poseidon2.],
  [Separation: a signed message of one member is a signed message of no other], [all],
    [Holds as content binding does where two members share a signature algorithm; other
    members differ in key type (@sec-mrk-sec-domains).], [As content binding.],
  [Hiding of the quads from a party that holds the signed message without the tree salt],
    [E, M], [Holds computationally when SHA-256 acts as a random function of an input
    with a secret, uniform 256-bit salt. No bound is cited. Equality of two messages
    stays visible.], [Holds under the same model for quantum algorithms, _assumed_. The
    generic attack on a stored message is Grover's search #cite("GROVER") for the salt,
    about $2^128$ evaluations.],
  [], [P], [The same, with $P$ and a secret, uniform field element.], [The same, with
    about $2^127$ evaluations.],
  [Unlinkability of two presentations that release the signed message or the signature],
    [all], [Does not hold: both values recur (@sec-mrk-priv-correlation).], [Does not
    hold: comparing two released values needs no computation.],
  [Completeness of a range opening: the run is every quad that the selector places
    inside], [indexed member], [Holds under content binding and issuer authenticity, on
    the conditions of @sec-mrk-partial, among them the issuer's word for the order of the
    index tree and for #rref("MRK-58").], [Does not hold
    as an issuer-attested property (first row). For a correct tree the argument keeps
    the margin of content binding.],
  [Agreement of a comparison key with its literal], [all], [Holds under content binding
    for a credential that Verify Proof accepts, and in a method proof, under the
    soundness of its proof system, for a key that passed the key check
    (@sec-mrk-key-leaf).], [The same, against this adversary.],
)

Table 8: security properties of the members against the two adversaries.

#issue(3)[
  The _assumed_ steps of Table 8 are: that the acceptance rule of #rref("MRK-31") is a
  variant that #cite("BRENDEL-ED25519") covers; the unforgeability of the Schnorr
  signature of #rref("MRK-23") with $P$ as its challenge hash; the collision resistance
  of $P$ as #rref("MRK-19") builds it; the hiding of a salted message; and every margin
  against the quantum adversary beyond the generic attacks named. A proof or a published
  analysis closes each.
]

== Separation of members and of hash inputs <sec-mrk-sec-domains>

Each SHA-256 member hashes its identifier into the signed message, and the salted profile
hashes it into every quad hash, leaf salt and leaf. The Poseidon2 profile begins each use
of $P$ for a quad, salt, leaf, node or message with its own domain and hashes the suite
value into the signed message. Two members with one signature algorithm therefore sign
digests of different inputs under one hash, and #rref("MRK-49") tests that a key has the
type of the member's signature algorithm. Below the signed message, members of one hash
profile share quad hashes, inner nodes or the primary tree by design.

== Tree salt <sec-mrk-sec-salt>

A party that holds a signed message, the tree salt, the configuration digest and, for a
Poseidon2 member, the value $"meta"$, recomputes the message for a guessed set of quads
and so confirms or refutes the guess. Two credentials of one member with one tree salt,
equal quads, equal proof configurations and one key have equal signed messages. #rref("MRK-26") therefore requires a uniform draw for
each credential; the seeded salts that the sparq repository offers for reproducible tests
are outside it.

== Resource exhaustion <sec-mrk-sec-limits>

RDFC-1.0 has inputs with blank nodes for which the Hash N-Degree Quads algorithm runs for
a long time #cite("RDF-CANON"), and building a tree reads every term and sorts the quads.
#rref("MRK-27") places the checks of the proof's members, of the length of the proof
bytes and of the key before canonicalization, and #rref("MRK-28") bounds the work of
conversion and canonicalization with limits that a conformance claim states.

== Maturity <sec-mrk-sec-maturity>

Ed25519, SHA-256, HMAC and ML-DSA-44 are standardized. The Schnorr signature of
@sec-mrk-schnorr and the byte hash $B$ are constructions of this document over Poseidon2
and Baby Jubjub, and the Baby Jubjub Multikey uses a private-use code. The Schnorr signer
of the sparq repository has had a source review for operations that depend on the private
key; its timing is unmeasured.

= Privacy Considerations <sec-mrk-privacy>

This section is non-normative.

== What a verifier receives <sec-mrk-priv-receives>

In disclosed mode the verifier receives the credential and the issuer proof with the tree
salt. In revealed mode it receives the signed message, the signature bytes and the
verification method. In hidden mode it receives what #mreq("VCQ-MOD-1") and
#rref("MRK-34") leave: the result, and the values that the proof method declares as
public (#rref("MRK-51")). A result can itself state a term or a count of the credential.

== Values that confirm guesses <sec-mrk-priv-holder>

The quad hashes of every member, and the root of the original SHA-256 profile, are
functions of the content alone. A party that holds one of them is able to confirm a guess
of a quad or of the credential, which is why #rref("MRK-34") keeps them private. A
configuration digest that a proof method makes public recurs in every presentation of
the credential and confirms a guess of the verification method and the creation time.

== Comparison keys <sec-mrk-priv-keys>

A key of class `0x01` to `0x06` or `0x08` determines the value that Table 7 reads from
its literal, up to the distinctions that a comparison ignores, such as the sign of zero.
#rref("MRK-34") keeps a key private with its term and releases it with a term that the
result or a public input states.

== Correlation <sec-mrk-priv-correlation>

The signed message and the signature bytes of a credential are the same in every
presentation that reveals them. Presentations of one credential in revealed mode are
therefore linkable to each other, across verifiers, and to the issuance by a verifier
that shares them with the issuer; #msec("sec-priv-correlation") discusses these
configurations. A credential that the issuer signs again under a new tree salt has a new
signed message, except by a collision of the hash.

== Parts of a credential <sec-mrk-priv-parts>

With path and range openings, the number of positions read and the depth of the tree depend on
the credential, and a proof method whose public sizes follow them declares so
(#mreq("VCQ-MTH-5")).

= Appendix A: Test vectors <sec-mrk-vectors>

This section is non-normative. Each vector illustrates steps of Hashing on given inputs;
@sec-mrk-vec-index lists the vectors that a complete set still needs.
Digests and signatures are in hexadecimal. The Ed25519 signatures are made with the key of
#cite("RFC8032"), section 7.1, TEST 1, whose public key is
`d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a`.

== Original SHA-256 profile <sec-mrk-vec-sha>

The quad
`_:c14n0 <http://ex/balance> "1250.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .`
has the quad hash

```
8c4a491021d82e07c77c748df8c123d9721163cb8da614c7d21a4aef901c1146
```

Together with `<urn:vc:1> <http://ex/name> "Alice"@en .`, the root is

```
311072a0f565868c243e392ea085e4c2fe752b39751e0707bcd7e42c78683682
```

With 32 bytes of `0x07` as the tree salt, $n = 2$ and 32 bytes of `0x09` in place of the
configuration digest, the signed message of `eddsa-sha256-merkle-2026` is

```
d79eb8afe1cbb6c7c146089a2522aa54a6a875176585d135a39d129d50be81a8
```

and its Ed25519 signature is

```
82f02d82b9845d064bae00df4668950cc03007af33ca6e9970ea0f5514b62eca
4af505ea8ada76d779bcfc7fa06dcafd997be37abedb75ff6a5ea2ef0bf33501
```

== Salted SHA-256 profile <sec-mrk-vec-salted>

The credential has three quads, listed in the order of their quad hashes:

```
<urn:s> <urn:p> "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> .
<urn:s> <urn:p> "café"@fr .
<urn:s> <urn:p> "+0255"^^<http://www.w3.org/2001/XMLSchema#unsignedByte> <urn:g> .
```

Their quad hashes are

```
134823ee4a3e5be57e9e691bb473c26e3acb3e8010e1e1ef70e0bbae74f203e4
5bc85d70b5b815b7dccd37680ffb5aea52d752ab2136147f53f95d77d529b57f
d6f4489e0f3e5567fd518d19af26266090afeb03805c66ae3d0f4030de02bf91
```

With 32 bytes of `0x07` as the tree salt, the leaf salt at position 0 is

```
6e131a1aa2cc94415b81ff499a4f5c1009aee64b931f95739333943ae5d9efda
```

the leaves are

```
a6d469f15e349d40c6d2356e4794ecf10857fee03835bcd9aa8e9fee7189fba7
415a80b73c3851ac7e798f07120b1130bce018c8d1dfc9be2b244882f7236aac
0fe3809b47e290217e53b3df5771d49b20efbc87cc5f418a7f8bb8d578e47aa2
```

and the root is

```
fc4a4ce8668698ac3b558df26d761d77fbf270ae1b510a0dd111d60c33324fbe
```

The bytes hashed in place of a canonical proof configuration are the one line
`<urn:p> <https://w3id.org/security#cryptosuite> "eddsa-sha256-merkle-salted-2026" .`
with its line feed. The line serves as input bytes; a configuration that meets
#rref("MRK-30") has three or four more quads and the datatype `sec:cryptosuiteString`. Its digest is

```
e288615f086849a7af1ccf66fa6c282e66d6fa5230d34713ad98505e7a21cd19
```

The signed message and its Ed25519 signature are

```
7ada8086e99b1c2fabeffd699576cde588612b558f875b6eb707965f1f31e326

e9306fc81e70d844b766670b7b213ced2ee477eea991a04f45bcc704b47d28fc
191f5756e91f0db8f9d1b3030136d3d2dc7abf9208cee6ae2086802a6f8da600
```

== Poseidon2 profile <sec-mrk-vec-poseidon>

The permutation $pi$ of #rref("MRK-19") maps $(0, 0, 0, 0)$ to

```
0x18dfb8dc9b82229cff974efefc8df78b1ce96d9d844236b496785c698bc6732e
0x095c230d1d37a246e8d2d5a63b165fe0fade040d442f61e25f0590e5fb76f839
0x0bb9545846e1afa4fa3c97414a60a20fc4949f537a68cceca34c5ce71e28aa59
0x18a4f34c9c6f99335ff7638b82aeed9018026618358873c982bbdde265b2ed6d
```

The suite value of `schnorr-poseidon2-merkle-2026` and the term hash of the default graph
are

```
0x28bc522d9aa85e85e67d0a3b45124f91251266934bd325a9aa440043e74f16ff
0x14acf45f4341c42ed4a746a67fefb355e7f484690e941d3d778167a9457090aa
```

The quad of @sec-mrk-vec-sha with the decimal literal has the quad hash

```
0x18b29490f68c4af6b3b2d96e0824344927f4f541e6dec5bb2802f3e288c5c1a2
```

With the tree salt 7, the tree of this one quad has the root

```
0x0a6bb130a5e4691b0f13a1abe83604e81f62a55e3c0f91ef15c859dee31c83ff
```

and, with $n = 1$, 32 bytes of `0x09` in place of the configuration digest and
$"meta" = 0$, the signed message is

```
0x11d3772b6e07a2d71fb63ccef479fc94c43e6c8837cf7e387737043504aed322
```

== Comparison keys <sec-mrk-vec-keys>

#table(
  columns: (2fr, 1fr, 1fr),
  table.header[Literal][Class, base key profile][Class, extended key profile],
  [`"1970-01-01"^^xsd:date`], [`0x00`], [`0x08`],
  [`"1970-01-01Z"^^xsd:date`], [`0x00`], [`0x7F`],
  [`"255"^^xsd:unsignedByte`], [`0x00`], [`0x01`],
  [`"256"^^xsd:unsignedByte`], [`0x00`], [`0x00`],
)

Table 9: the class byte of four literals.

Under the legacy timezone reading, `"2000-02-29T00:00:00Z05:30"^^xsd:dateTime` has the
class `0x03` and a payload that begins with the bytes `80 00 00 dd 99 78 c0 40`.


== Vectors in the repository and the test-vector plan <sec-mrk-vec-index>

#table(
  columns: (2.6fr, 3fr),
  table.header[File in the sparq repository][What it fixes],
  [`crates/sparq-merkle-suite/tests/suites.rs`], [The quad hash, root and signed message
    of @sec-mrk-vec-sha and of @sec-mrk-vec-poseidon; keys of derived integer types and
    of dates; agreement of key order with a SPARQL engine on random literals; refusals
    of the native verification functions.],
  [`crates/sparq-merkle-suite/tests/sha_parity.rs`,
    `zk/sparql-evaluator/model/tests/merkle_suite.rs`], [The signature of
    @sec-mrk-vec-sha; agreement of the two implementations of the original SHA-256
    profile; the legacy timezone reading.],
  [`crates/sparq-zk/src/poseidon2.rs`], [The value of the permutation in
    @sec-mrk-vec-poseidon.],
  [`crates/sparq-merkle-suite/tests/sha_salted.rs`], [The vectors of @sec-mrk-vec-salted,
    a second tree salt, and refusals of the salted member.],
  [`crates/sparq-merkle-suite/tests/noir_pin.rs`,
    `crates/sparq-merkle-suite/tests/live_noir.rs`], [Agreement of the circuit library with
    the native Poseidon2 profile: constants, among them the suite value and the term hash
    of the default graph of @sec-mrk-vec-poseidon, term identities, and openings in hidden
    and in revealed mode.],
)

Table 10: test files.

A complete set, still to be made, has the following vectors, each keyed to the requirement
identifiers that it exercises.

+ For each member, one credential as a JSON-LD document with its proof options, canonical
  quads, canonical proof configuration, tree salt, leaves, roots, signed message,
  `proofValue` and verification result.
+ One secured document for each refusal of #rref("MRK-39"), #rref("MRK-3"),
  #rref("MRK-4"), #rref("MRK-5"), #rref("MRK-8"), #rref("MRK-29") and #rref("MRK-30"),
  and one input beyond a declared limit of #rref("MRK-28").
+ One literal for each row of Table 7 under each key profile and under the legacy
  timezone reading, with payloads at the bounds of each row.
+ Signature bytes that #rref("MRK-31") and #rref("MRK-40") accept and refuse, including
  the neutral point and a point outside the subgroup.
+ For the indexed member: the index order of a credential, its issuer digest, a path
  opening in each tree, range openings with a run in the middle, an empty run in the
  middle and an empty run at each end, a range opening with an interval of class `0x01`
  and one of class `0x08`, one secured document for each of the first three refusals of
  #rref("MRK-58"), and a test at the interface that orders quads by index key with two
  equal keys, which a credential gives only through a collision.
+ For two credentials with equal quads under two tree salts: their content values
  (#rref("MRK-35")).

= Appendix B: Implementation status <sec-mrk-status>

This section is non-normative. #emph[Specified] refers to this document,
#emph[implemented] to the sparq repository at the commit of the status section,
#emph[demonstrated] to its tests, and #emph[pending] to work that has no code there.

#table(
  columns: (1.7fr, 0.8fr, 1.9fr, 1.9fr, 1.3fr),
  table.header[Member][Specified][Implemented: issue and verify over canonical
    N-Quads][Implemented: opened by a proof method][Demonstrated],
  [`eddsa-sha256-merkle-2026`], [yes], [`sparq-merkle-suite`, module `sha256`], [The
    relation model of the zkVM proof method (`zk/sparql-evaluator/model`), by whole-tree
    opening with a checked configuration read as N-Quads. The host of that method refuses
    the member.],
    [`suites.rs`, `sha_parity.rs`],
  [`eddsa-sha256-merkle-salted-2026`], [yes], [`sparq-merkle-suite`, module
    `sha256_salted`, behind the feature `sha256-salted`], [no], [`sha_salted.rs`],
  [`schnorr-poseidon2-merkle-2026`], [yes], [`sparq-merkle-suite`, module `poseidon`],
    [The circuit library `zk/noir-query/core` and the circuit proof method
    (`crates/sparq-zk-query`), by whole-tree opening with an issuer-attested
    configuration. The holder's verification that #rref("MRK-52") requires runs on
    N-Quads.], [`suites.rs`, `noir_pin.rs`, `live_noir.rs`],
  [`mldsa44-sha256-merkle-2026`], [yes, at risk], [pending], [pending], [no],
  [`schnorr-poseidon2-merkle-pos-2026`], [yes, provisional and at risk], [pending: module
    `indexed` of `sparq-merkle-suite`, in a change under review], [pending: path and
    range openings in the circuit library, in the same change], [pending],
)

Table 11: status of the members.

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document. The change under review for the indexed member
computes the comparison keys of its quads with the legacy timezone reading, which
#rref("MRK-11") reserves for two older identifiers, and refuses to issue a credential
with a literal on which the two readings give different keys. The keys of the quads of
every credential that it issues therefore agree with the reading of #rref("MRK-11"). The
key of the `created` value of the proof configuration takes the reading of
#rref("MRK-11"), and the member refuses to issue a credential whose `created` value is
not an `xsd:dateTime` of class `0x03`.

= Appendix C: Requirement index <sec-mrk-req-index>

The classes are those of @sec-mrk-conformance: conforming proof (D), issuing processor
(I), verifying processor (V), conforming opening (O), proof method specification (M) and
member specification (S). Where a requirement has parts for several roles, a class is
bound by the parts for its role: D by the form of a value, I by its construction, V and
O by its checks, M by what a proof method specification states. An opening that takes a
value as an input under #rref("MRK-50") or #rref("MRK-52") meets the requirement that
defines the value through their checks. #rref("MRK-29") and #rref("MRK-30") bind an opening that uses a checked
configuration. The identifiers MRK-6, MRK-24, MRK-25, MRK-37 and MRK-38 are retired.

#table(
  columns: (0.9fr, 1fr, 0.9fr, 0.9fr, 1fr, 0.9fr),
  table.header[Id][Section][Classes][Id][Section][Classes],
  [#rref("MRK-1")], [@sec-mrk-conformance], [all],
  [#rref("MRK-2")], [@sec-mrk-members], [I, V],
  [#rref("MRK-3")], [@sec-mrk-vm], [I, V, O],
  [#rref("MRK-4")], [@sec-mrk-proof], [D, V],
  [#rref("MRK-5")], [@sec-mrk-proof], [D, V],
  [#rref("MRK-7")], [@sec-mrk-term], [I, V, O],
  [#rref("MRK-8")], [@sec-mrk-term], [I, V],
  [#rref("MRK-9")], [@sec-mrk-key-use], [O, M],
  [#rref("MRK-10")], [@sec-mrk-key-classes], [I, V, O],
  [#rref("MRK-11")], [@sec-mrk-key-classes], [I, V, O],
  [#rref("MRK-12")], [@sec-mrk-key-use], [O],
  [#rref("MRK-13")], [@sec-mrk-key-use], [O, M],
  [#rref("MRK-14")], [@sec-mrk-key-use], [O],
  [#rref("MRK-15")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-16")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-17")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-18")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-19")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-20")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-21")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-22")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-23")], [@sec-mrk-schnorr], [I, V, O],
  [#rref("MRK-26")], [@sec-mrk-create], [I],
  [#rref("MRK-27")], [@sec-mrk-verify], [V],
  [#rref("MRK-28")], [@sec-mrk-transformation], [I, V],
  [#rref("MRK-29")], [@sec-mrk-config], [I, V, O],
  [#rref("MRK-30")], [@sec-mrk-config], [I, V, O],
  [#rref("MRK-31")], [@sec-mrk-verification], [V, O],
  [#rref("MRK-32")], [@sec-mrk-opening], [O],
  [#rref("MRK-33")], [@sec-mrk-opening], [O],
  [#rref("MRK-34")], [@sec-mrk-opening], [O],
  [#rref("MRK-35")], [@sec-mrk-opening], [O, M],
  [#rref("MRK-36")], [@sec-mrk-opening], [O],
  [#rref("MRK-39")], [@sec-mrk-proof], [D, I, V],
  [#rref("MRK-40")], [@sec-mrk-schnorr], [D, I, V, O],
  [#rref("MRK-41")], [@sec-mrk-algorithms], [I, V],
  [#rref("MRK-42")], [@sec-mrk-instantiate], [I, V],
  [#rref("MRK-43")], [@sec-mrk-create], [I],
  [#rref("MRK-44")], [@sec-mrk-verify], [V],
  [#rref("MRK-45")], [@sec-mrk-transformation], [I, V],
  [#rref("MRK-46")], [@sec-mrk-hashing], [I, V],
  [#rref("MRK-47")], [@sec-mrk-config], [I, V],
  [#rref("MRK-48")], [@sec-mrk-serialization], [I],
  [#rref("MRK-49")], [@sec-mrk-verification], [V],
  [#rref("MRK-50")], [@sec-mrk-opening], [O],
  [#rref("MRK-51")], [@sec-mrk-opening], [M],
  [#rref("MRK-52")], [@sec-mrk-opening], [O, M],
  [#rref("MRK-53")], [@sec-mrk-index], [I, V, O],
  [#rref("MRK-54")], [@sec-mrk-partial], [O],
  [#rref("MRK-55")], [@sec-mrk-partial], [O, M],
  [#rref("MRK-56")], [@sec-mrk-partial], [O, M],
  [#rref("MRK-57")], [@sec-mrk-members], [S],
  [#rref("MRK-58")], [@sec-mrk-index], [I, V],
)

Table 12: the requirements and the classes that each binds.

= Appendix D: Revision history <sec-mrk-revisions>

This section is non-normative.

- 14 December 2026: rewrite of the draft of 10 October 2026 in the form of the W3C Data
  Integrity cryptosuite specifications. New: the indexed member
  `schnorr-poseidon2-merkle-indexed-2026` (provisional), a closed set of proof members with
  the proof purpose `assertionMethod`, credential identity through the content value, and
  the security table for a classical and a quantum adversary.
- 14 December 2026, later: the indexed member takes the identifier
  `schnorr-poseidon2-merkle-pos-2026` of the change under review. Its index key places
  the comparison key of the object before the object's identity, the index tree salts
  its leaves as the primary tree does, the signed message covers the issuer digest, the
  issuance conditions of #rref("MRK-58") are new, and a range opening takes a selector
  with an interval of one key class.

= References <sec-mrk-refs>

== Normative references <sec-mrk-refs-normative>


#references((
  ("CID", [Jones, M. B.; Sporny, M. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("IEEE754", [IEEE. #emph[IEEE Standard for Floating-Point Arithmetic]. IEEE 754-2019.]),
  ("MULTICODEC", [Multiformats. #emph[The multicodec table], as of 13 December 2026.
    https://github.com/multiformats/multicodec/blob/master/table.csv.]),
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
  ("RFC2104", [Krawczyk, H.; Bellare, M.; Canetti, R. #emph[HMAC: Keyed-Hashing for Message
    Authentication]. RFC 2104, IETF, February 1997.
    https://www.rfc-editor.org/rfc/rfc2104.]),
  ("RFC2119", [Bradner, S. #emph[Key words for use in RFCs to Indicate Requirement Levels].
    RFC 2119, IETF, March 1997. https://www.rfc-editor.org/rfc/rfc2119.]),
  ("RFC8032", [Josefsson, S.; Liusvaara, I. #emph[Edwards-Curve Digital Signature Algorithm
    (EdDSA)]. RFC 8032, IETF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("SPARQL12-QUERY", [Hartig, O.; Seaborne, A.; Taelman, R.; Williams, G.; Pellissier Tanon, T.
    (eds). #emph[SPARQL 1.2 Query Language]. W3C Working Draft, 8 October 2026.
    https://www.w3.org/TR/2026/WD-sparql12-query-20261008/.]),
  ("VC-DATA-INTEGRITY", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Longley, D.; Bernstein, G.
    (eds). #emph[Verifiable Credential Data Integrity 1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/.]),
  ("VC-DATA-MODEL-2.0", [Sporny, M.; Thibodeau Jr, T.; Herman, I.; Cohen, G.; Jones, M. B.
    (eds). #emph[Verifiable Credentials Data Model v2.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-data-model-2.0-20250515/.]),
  ("VC-DI-EDDSA", [Sporny, M.; Bernstein, G.; Thibodeau Jr, T. (eds). #emph[Data Integrity
    EdDSA Cryptosuites v1.0]. W3C Recommendation, 15 May 2025.
    https://www.w3.org/TR/2025/REC-vc-di-eddsa-20250515/.]),
  ("XMLSCHEMA11-2", [Peterson, D.; Gao, S.; Malhotra, A.; Sperberg-McQueen, C. M.;
    Thompson, H. (eds). #emph[W3C XML Schema Definition Language (XSD) 1.1 Part 2:
    Datatypes]. W3C Recommendation, 5 April 2012.
    https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/.]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 14 December 2026. Published on this site as
    `zksparql-answers`.]),
))

== Informative references <sec-mrk-refs-informative>

#references((
  ("BABYJUBJUB", [Whitehat, B.; Baylina, J.; Bellés, M. #emph[Baby Jubjub Elliptic Curve].
    Ethereum Improvement Proposal 2494, 2020. https://eips.ethereum.org/EIPS/eip-2494.]),
  ("BHT", [Brassard, G.; Høyer, P.; Tapp, A. #emph[Quantum cryptanalysis of hash and
    claw-free functions]. ACM SIGACT News 28(2), 1997.
    https://doi.org/10.1145/261342.261346.]),
  ("BRENDEL-ED25519", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable
    Security of Ed25519: Theory and Practice]. IEEE Symposium on Security and Privacy,
    2021. https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("RFC6962", [Laurie, B.; Langley, A.; Kasper, E. #emph[Certificate Transparency]. RFC
    6962, IETF, June 2013. https://www.rfc-editor.org/rfc/rfc6962.]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
))
