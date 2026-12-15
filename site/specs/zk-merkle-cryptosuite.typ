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
  computed from the root of the tree, the number of quads, a fresh random value and the
  proof configuration, which holds the options that describe the proof. A party that holds
  the quads, that random value and the proof configuration recomputes the message and
  checks the signature over it. A proof method is a scheme by which a holder produces a
  proof about its credentials and a verifier checks that proof. A proof method
  that keeps the credential with its holder recomputes the message inside its computation
  from the holder's data, and the signature is checked there or by the verifier. The encoding of
  each literal carries a comparison key, a number computed from the literal's datatype and
  spelling. For two literals of one kind whose values the key represents, such as two
  decimals or two dates, comparing the keys compares the values. Five members combine
  SHA-256 with Ed25519 or ML-DSA-44, and Poseidon2 with a Schnorr signature or a stateful
  hash-based signature built from Poseidon2. A sixth, provisional member adds a tree sorted by predicate, object and subject, from which a
  computation authenticates the quads with a given predicate, or predicate and object,
  and shows that the credential has no other such quad.
]

#sotd()

This document describes research prototypes that have had no external security audit.
The implementation report #cite("ZKSPARQL-IMPL") gives the code status of each member
(@sec-mrk-status).

Three members are at risk: `mldsa44-sha256-merkle-2026`, `lms-poseidon2-merkle-2026`
and the provisional `schnorr-poseidon2-merkle-pos-2026`. A feature marked as at risk is normative in this
draft. A later draft may change or remove it. Four issues are open: the term hash of the
provisional member (Issue 1), the N-Quads form under two older identifiers (Issue 2),
the assumed steps of the security table (Issue 3) and the planned division of this
document into modules (Issue 4).

The document is written as input for standardization, with classes of products, a
registry of members, numbered issues and test vectors. It depends on #cite("ZKSPARQL-ANSWERS"), a draft, for the issuance profile and the
signature modes.

= Introduction <sec-mrk-intro>

This section is non-normative. Its subsections 1.1 to 1.3 are normative.

This document uses the model of query requests, method proofs and signature modes of
section 1 of the main specification (#msec("sec-intro")), with the terms that
@sec-mrk-terminology adopts. Under `eddsa-rdfc-2022` #cite("VC-DI-EDDSA") the issuer
signs two #dfn[digests], fixed-length hash outputs: the hash of the canonical #dfn[proof
configuration], the options that describe the proof, followed by the hash of the
canonical credential without `proof` #cite("RDF-CANON") (step 4 of
#msec("sec-profile-rdfc")). A proof method that authenticates such a credential inside its
computation therefore canonicalizes and hashes the whole document there. In this family
the issuer canonicalizes the document and commits to its content one quad at a time. An
#dfn[opening] inside the computation authenticates data of one credential against its
signed message, which it reconstructs from #dfn[private inputs], values that the holder
supplies privately to the computation: the quads that it reads, a secret random value and
the configuration digest. In hidden mode the computation checks
the issuer signature. In revealed mode the verifier checks it.

The following constructions let the computation work directly with quads.

/ #dfn[Tree salt]:
  The issuer mixes a fresh random value into the signed message. A recipient testing
  a guess at the content against that message needs the salt as well
  (@sec-mrk-sec-salt).
/ #dfn[Merkle tree]:
  Start with one #dfn[leaf] per quad, each holding a digest of that quad, salted in
  some members. Pad this row to a power of two, hash consecutive pairs to form the
  next row and repeat until one digest remains, the #dfn[Merkle root]. The signed
  message covers the root and the number of quads. For a fixed construction, tree
  salt and leaf count, two different rows giving the same root yield a
  #dfn[collision], two different inputs to a hash with the same output. Starting at
  a differing leaf, follow the two paths up to the first equal parent digests.
/ #dfn[Comparison key]:
  A literal carries a number derived from its datatype and spelling. Its first byte,
  the #dfn[key class], says what kind of value the literal has. For two keys in
  the same class that represents a value, for example two decimals or two dates, the
  numbers have the order of the values (@sec-mrk-keys).
/ Index tree:
  The indexed member builds a primary tree and an index tree over the same quads.
  The index tree orders them by
  predicate, object comparison key, object, subject and graph name. All quads with a
  given predicate are neighbours. Within them, so are the quads with a given object,
  or with object values in an interval of class `0x01` (decimals and integers) or
  `0x08` (dates without a timezone). The quads on either side,
  where present, show where the matches start and end (@sec-mrk-partial).

The signed message of the indexed member covers both roots and the issuer digest, a hash
of the encoded issuer IRI. An opening of that member can read no quad and authenticate
the issuer alone, taking both roots and the issuer digest as private inputs
(#rref("MRK-56")).

#table(
  columns: (1fr, 3.2fr),
  table.header([*Role*], [*Algorithm*]),
  [Issuer], [Create Proof (@sec-mrk-create).],
  [Holder], [Verify Proof when obtaining the credential graph (@sec-mrk-verify), the call
    in #msec("sec-profile-merkle").],
  [Proof method], [An opening inside its computation. For every member, one that reads
    every quad (@sec-mrk-opening). For the indexed member alone, one that reads selected
    quads with the digests on their way from their leaves to the roots, or one that reads
    no quad and takes both roots and the issuer digest as private inputs
    (@sec-mrk-partial).],
  [Verifier], [In revealed mode, Signature Verification (@sec-mrk-verification) in
    #msec("sec-alg-records"). In #dfn[disclosed mode], where the method proof carries the
    credential, the method's `Verify` runs Verify Proof through Obtain Credential Graph
    (#mreq("VCQ-MOD-3")). For another representation the method defines the check.],
)
Table 1: the roles and their algorithms.

Different computations favour different combinations of hashes and signatures.
A #dfn[zero-knowledge virtual machine] (zkVM) runs an ordinary program and produces
a proof of its execution. Many such machines accelerate SHA-256, which suits the
members that pair it with Ed25519. An #dfn[arithmetic circuit] expresses the checks
as equations over a #dfn[prime field], the integers with arithmetic modulo a prime.
Poseidon2 hashes the #dfn[field elements], the members of this field, directly, and the curve for the Schnorr
signature uses the same field. ML-DSA-44 is designed for security against a quantum
adversary (@sec-mrk-pq). A #dfn[stateful hash-based signature] signs each message with a
fresh #dfn[one-time key], a signing key for one use, and the signer keeps a record of the keys it has used. Its security
rests on properties of a hash function. @sec-mrk-hbs builds
one from Poseidon2.

== Terminology <sec-mrk-terminology>

This document adopts the following definitions by reference.

- #cite("VC-DATA-MODEL-2.0") defines #dfn[verifiable credential] (credential),
  #dfn[issuer], #dfn[holder] and #dfn[verifier].
- #cite("VC-DATA-INTEGRITY") defines #dfn[data integrity proof], #dfn[cryptosuite],
  #dfn[proof options], #dfn[verification method], #dfn[unsecured data document],
  #dfn[secured data document] and, in its section 4, #dfn[input document]. #cite("CID") defines #dfn[Multikey] and #dfn[multibase].
- #cite("RDF12-CONCEPTS") defines #dfn[quad], #dfn[IRI], #dfn[literal], #dfn[blank node],
  #dfn[lexical form], #dfn[datatype], #dfn[language tag], #dfn[triple term] and
  #dfn[base direction]. #cite("RDF-CANON") specifies #dfn[canonical N-Quads].
- The main specification defines #dfn[issuance profile], #dfn[issuer proof],
  #dfn[issuer signature], #dfn[signed message], #dfn[query request],
  #dfn[answer presentation], #dfn[proof method], #dfn[method proof], #dfn[statement],
  #dfn[witness], #dfn[holder service], #dfn[verifier service], #dfn[stored request],
  #dfn[dataset commitment],
  #dfn[in-proof hash],
  #dfn[credential graph], #dfn[revealed signature record], #dfn[credential check] and
  #dfn[secured view] in #msec("sec-terminology"), and the #dfn[signature modes] hidden, revealed and
  disclosed in #msec("sec-modes"). For this family the issuer proof is the
  credential's data integrity proof. Each signed message is 32 bytes.

In a quad `(s, p, o, g)`, the four components are the subject, predicate, object and graph
name. Where the quad belongs to the default graph, which has no name in RDF, `g` is the
#dfn[default-graph marker] of this document. Positions start at zero. In this document
`n` counts the quads of one credential. In the main specification `n` counts credentials.

The following terms apply to this family.

/ #dfn[Member]: One cryptosuite in the registry of @sec-mrk-members.
/ #dfn[Public inputs]: The values against which the verifier service checks a method
  proof, computed from the stored request and the answer presentation.
/ #dfn[Private inputs]: The values that the holder service supplies to a method's
  computation as the witness, for example a credential and its issuer proof.
/ #dfn[Canonical quads]: The set returned by Transformation (@sec-mrk-transformation),
  with the blank node labels assigned by RDFC-1.0.
/ #dfn[Term encoding]: The byte string `enc(t)` for an RDF term `t` or the default-graph
  marker as specified in @sec-mrk-term.
/ Comparison key: The 31 bytes assigned to a literal by its member, datatype and lexical
  form. The first byte is the key class. The remaining 30 bytes are the #dfn[payload].
/ #dfn[Key profile]: The choice of _base_ or _extended_ rules for assigning comparison
  keys (@sec-mrk-key-classes).
/ #dfn[Quad hash]: A digest of the four term encodings, determined by the member and
  the quad.
/ Tree salt: The random input drawn for one credential under #rref("MRK-26").
/ #dfn[Leaf salt]: A value derived from the tree salt and the position of a leaf.
/ Leaf: A bottom node of a Merkle tree over the quads of a credential. It holds a quad
  hash, the digest of a quad hash together with its leaf salt, or a padding value.
/ Merkle tree and Merkle root: A binary tree in which each inner node holds the
  digest of its left and right children in that order. The value at its top node is
  the Merkle root.
/ #dfn[Signature tree]: The binary tree of height 20 of the hash-based signature
  (@sec-mrk-hbs), with $2^20$ leaf positions. At a position where the issuer created a
  one-time key the leaf holds a hash of that key's one-time public key. A subtree with no
  such position can be represented by one root derived under #rref("MRK-61"). The root of
  the tree is part of the public key.
/ #dfn[Hash profile]: The rules for hashing terms and quads, forming leaves and inner
  nodes, and computing the signed message.
/ Opening: The part of a proof method's computation that authenticates data of one
  credential against its signed message: quads, or for the indexed member possibly the
  issuer digest alone.
/ #dfn[Whole-tree opening]: An opening that reads every quad of a credential and rebuilds
  the member's tree, which for the indexed member is its primary tree (@sec-mrk-opening).
/ #dfn[Merkle path]: The digests of the siblings on the route from one leaf to the root.
/ #dfn[Path opening]: An opening that computes a root from one quad, its position and its
  Merkle path (@sec-mrk-partial).
/ #dfn[Range opening]: An opening that authenticates, by path openings in the index tree
  of the indexed member, a sequence of consecutive quads, the #dfn[run], together with
  the quad on either side of it where present (@sec-mrk-partial).

`0x` introduces hexadecimal notation, with two digits per byte. `||` concatenates byte
strings. `u32(x)` writes the unsigned integer `x` in four bytes, most significant first
(big-endian). Little-endian places the least significant byte first. `r` is the prime
modulus of the field of @sec-mrk-poseidon.

The prefixes `sec:`, `xsd:` and `rdf:` expand respectively to
`https://w3id.org/security#`, `http://www.w3.org/2001/XMLSchema#` and
`http://www.w3.org/1999/02/22-rdf-syntax-ns#`. The prefixes `cred:` and `vcq:`
expand to `https://www.w3.org/2018/credentials#` and `https://w3id.org/sparq/vcq#`.

== Conformance <sec-mrk-conformance>

The abstract, the status section, the sections marked as non-normative, and all diagrams,
examples and notes in this specification are non-normative. Everything else is normative.
The key words #strong[MUST] and #strong[MUST NOT] in this document are to be
interpreted as described in BCP 14 #cite("RFC2119") #cite("RFC8174") when, and only when,
they appear in all capitals.

Each requirement carries an identifier of the form `MRK-<n>`, printed in brackets where it
begins. @sec-mrk-req-index lists the retired identifiers and assigns each current
requirement to its product classes.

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
  [`lms-poseidon2-merkle-2026` (at risk)], [Poseidon2 (@sec-mrk-poseidon)], [extended],
    [Stateful hash-based signature over Poseidon2 (@sec-mrk-hbs)], [whole tree],
  [`schnorr-poseidon2-merkle-pos-2026` (provisional, at risk)], [Poseidon2 with an
    index tree (@sec-mrk-index)], [extended], [Schnorr over Baby Jubjub
    (@sec-mrk-schnorr)], [whole tree, path, range],
)

Table 2: the registry of members. A #dfn[Poseidon2 member] has a Poseidon2 hash profile,
and a #dfn[SHA-256 member] a SHA-256 hash profile. `eddsa-sha256-merkle-2026` and
`mldsa44-sha256-merkle-2026` share the original SHA-256 profile. Their leaves can differ
where the legacy reading of #rref("MRK-11") changes the key of a literal, as for the first
date-time of @sec-mrk-vec-keys, and agree for the second.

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
its keys (@sec-mrk-vm), its proof bytes (@sec-mrk-proof), its signed message and its
security assessment against classical and quantum adversaries, as a column pair of
Table 8. A change to any encoding of a member
#strong[MUST] take a new identifier.

= Data Model <sec-mrk-data>

#issue(4)[
  A later revision moves the term encoding (@sec-mrk-term), the comparison keys
  (@sec-mrk-keys) and the field, hash functions and term hashes of the Poseidon2 profile
  (@sec-mrk-poseidon, #rref("MRK-19"), #rref("MRK-20")) to an encodings module, and the
  Schnorr signature (@sec-mrk-schnorr) and the stateful hash-based signature
  (@sec-mrk-hbs) to a signature-algorithms module. This document then cites both
  modules. Each moved requirement keeps its `MRK` identifier as an alias of its new
  identifier, and the requirement index (Appendix C) names both.
]

== Verification methods <sec-mrk-vm>

The verification method is a Multikey #cite("CID"). Its `publicKeyMultibase`
string is the #dfn[Multikey encoding] of the public key. Table 3 gives the multibase
header and base, then the bytes to encode, including the multicodec prefix.

The #dfn[base58-btc multibase encoding] of a byte string is the header `z` of section 2.4
of #cite("CID"), followed by the output of Example 18 there for those bytes in the
base-58-btc alphabet of section 2.4. Decoding requires the header `z` followed only by
characters of that alphabet, and gives the output of Example 19 there for the characters
after `z`. Where step 5 of section 3.1 and step 8 of section 3.2
of #cite("CID") differ from those examples, this document follows the examples.

#table(
  columns: (1.25fr, 1.2fr, 2.8fr),
  table.header([*Algorithm*], [*Multibase*], [*Bytes in order*]),
  [Ed25519], [`z`, base58-btc],
  [The Ed25519 Multikey of section 2.1.1 of #cite("VC-DI-EDDSA"): `0xed 0x01`, then the
    32-byte public key.],
  [Schnorr over Baby Jubjub], [`f`, lower-case base16],
  [`0x81 0x80 0xc0 0x01`, then coordinates `x` and `y`, each 32 bytes big-endian.
    The string has 137 characters.],
  [ML-DSA-44 (at risk)], [`z`, base58-btc],
  [`0x90 0x24`, then the 1312-byte public key of #cite("FIPS204").],
  [Hash-based signature over Poseidon2 (at risk)], [`f`, lower-case base16],
  [`0x82 0x80 0xc0 0x01`, then the key identifier `I` and the root `T` of @sec-mrk-hbs,
    each 32 bytes big-endian. The string has 137 characters.],
)
Table 3: public keys as Multikey values.

The Baby Jubjub and hash-based prefixes encode the private-use codes `0x300001` and
`0x300002` as variable-length integers. Use of a registered code for either would require
a new member identifier. The ML-DSA-44
prefix encodes `0x1210`, listed as `mldsa-44-pub` with status draft in #cite("MULTICODEC").

The #dfn[order of a point] on a curve is the least positive number of copies of the
point whose sum is the neutral point, the identity for addition. A #dfn[subgroup]
generated by a point consists of all its multiples.

#rid("MRK-3") A processor or opening #strong[MUST] apply the #dfn[key validity
rule] for the member's algorithm below and refuse every other key.

- *Ed25519.* The 32 bytes decode to a point by section 5.1.3 of #cite("RFC8032"),
  are the canonical encoding of that point, and the point has order greater than 8.
- *Baby Jubjub.* Both unsigned coordinates are below `r` (@sec-mrk-poseidon).
  The point lies on the curve of @sec-mrk-schnorr, belongs to the subgroup of
  prime order `L` and differs from the neutral point `(0, 1)`.
- *ML-DSA-44.* The public key has exactly 1312 bytes.
- *Hash-based signature over Poseidon2.* The 64 bytes after the prefix give `I` below
  $2^128$ and `T` below `r`, each read as an unsigned big-endian integer.

== Proof representations <sec-mrk-proof>

#rid("MRK-39") The issuer proof #strong[MUST] be one map containing exactly the
following string-valued members, with the meanings in section 2.1 of
#cite("VC-DATA-INTEGRITY"). Only `created` is optional.

- `type` is `DataIntegrityProof`.
- `cryptosuite` is the member identifier.
- `verificationMethod` is a valid URL in the sense of section 3.3 of #cite("CID") and an
  absolute IRI, and identifies a verification method of @sec-mrk-vm. Create Proof applies
  this test, and Verify Proof applies it whether or not the caller supplies the key.
- `proofPurpose` is `assertionMethod`.
- `proofValue` is the base58-btc multibase encoding (@sec-mrk-vm) of the
  #dfn[proof bytes]. These are the #dfn[signature bytes], the issuer signature in
  the member's encoding, followed by the tree salt.
- `created`, when present, is in the lexical space of `xsd:dateTimeStamp`
  #cite("XMLSCHEMA11-2").

Create Proof and Verify Proof refuse additional members, including `expires`,
`domain`, `challenge`, `nonce`, `previousProof`, `id` and `@context`. The proof
expresses an assertion with no proof expiry. The credential expresses its validity
period through `validFrom` and `validUntil`.

#table(
  columns: (1.25fr, 1.5fr, 2fr),
  table.header([*Algorithm*], [*Signature bytes*], [*Tree salt*]),
  [Ed25519], [64 #cite("RFC8032")], [32 bytes],
  [Schnorr], [64 (#rref("MRK-40"))], [One field element as 32 bytes big-endian],
  [ML-DSA-44], [2420 #cite("FIPS204")], [32 bytes],
  [Hash-based over Poseidon2], [4900 (#rref("MRK-60"))], [One field element as 32 bytes
    big-endian],
)
Table 4: the proof bytes.

#rid("MRK-4") The proof bytes #strong[MUST] have exactly the combined length of the
two parts in Table 4. A verifying processor #strong[MUST] refuse any other length.

#rid("MRK-5") For a Poseidon2 member the salt #strong[MUST] encode an unsigned
integer less than `r`. A verifying processor #strong[MUST] refuse any other value.

The issuer proof delivers the salt to the holder. #mreq("VCQ-PRE-7") and
#rref("MRK-34") govern its release.

== Term encoding <sec-mrk-term>

Each of the four components of a quad is encoded as a byte string that begins with a
#dfn[kind] byte.

#rid("MRK-7")
The term encoding `enc(t)` #strong[MUST] be the following, where a #emph[framed string]
is the length in bytes of the string's UTF-8 encoding, as a 32-bit unsigned big-endian
integer, followed by those bytes.

#table(
  columns: (1.4fr, 0.6fr, 3.4fr),
  table.header[Term][Kind][Bytes after the kind byte],
  [Default-graph marker in position `g`], [`0x00`], [None.],
  [An IRI], [`0x01`], [The framed IRI.],
  [A blank node], [`0x02`], [The framed canonical label, which is the label after `_:`.],
  [A literal], [`0x03`], [The framed lexical form, the framed datatype IRI, the framed
    language tag, and the 31 bytes of the comparison key (@sec-mrk-keys). The language tag
    of a literal that has none is the empty string.],
)

Table 5: term encodings.

In a quad that #rref("MRK-8") admits, the datatype IRI of a literal with a language tag is
`http://www.w3.org/1999/02/22-rdf-syntax-ns#langString`. Language tags are in lower case
(@sec-mrk-transformation). `enc'(t)` denotes `enc(t)` with the comparison key removed;
for every term other than a literal the two are equal.

#rid("MRK-8")
A processor #strong[MUST] refuse a quad that contains a triple term, a literal with a base
direction, or a string of more than $2^32 - 1$ bytes.

== Comparison keys <sec-mrk-keys>

=== What a comparison key is <sec-mrk-key-what>

This section is non-normative.

Every RDF literal has a lexical form, which is a string, and a datatype IRI. A
language-tagged string also has a language tag. A directional language-tagged string has
both a tag and a base direction. The value is what these denote, and several strings denote one value: `"18"`, `"+18"`
and `"018"` of type `xsd:integer` and `"18.0"` of type `xsd:decimal` all denote eighteen.
A filter such as `FILTER(?age >= 18)` compares values, so its evaluation starts with the
parsing of lexical forms.

A comparison key is the outcome of that parsing, written as a number of fixed width. Its
key class says what kind of value the literal has and whether the key represents it. For
example, class `0x01` scales a decimal to an integer and adds an offset so that negative
values sort before zero in an unsigned comparison. For two valid literals in one of the
classes `0x01` to `0x06` and `0x08`, the order of the payloads is the order of the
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
  [`"chat"@fr`], [`0x00`], [All zero. Evaluation uses the string `chat` and the language
    tag `fr`.],
)

Table 6: examples of comparison keys.

When `?age` is bound to the first literal of Table 6, a computation that compares keys
turns the filter above into one comparison of two integers: the payload of the literal's
key against the payload of the key of the constant `18`. A value comparison using the key
stored in the leaf requires the key check of #rref("MRK-9"): the computation derives the
key from the lexical form and requires that it equals the stored key. The constant has
no leaf, and its key comes from the derivation rule of #rref("MRK-9"). A computation that
checks the key of a literal once can read the checked key in every later comparison of
that literal. A computation can also evaluate from the literal components of #rref("MRK-13")
throughout and use no key. A comparison of keys is this short when both keys have one class among those that
represent a value. For keys of two classes, such as a decimal and a double, and for the
classes `0x00` and `0x7F`, the computation evaluates from the literal components listed in
#rref("MRK-13") or refuses the case under that requirement.

A key has 31 bytes so that it is below $2^248$ and fits in one element of the field of
@sec-mrk-poseidon, whose modulus is above $2^253$. A circuit compares two keys as
integers below $2^248$.

=== Classes and payloads <sec-mrk-key-classes>

The #dfn[extended key profile] is Table 7 as written. The #dfn[base key profile] applies
one rule before Table 7: both a literal of type `xsd:date` and a literal of a datatype
derived from `xsd:integer` receive the all-zero key, class `0x00` with a zero payload.
Every other literal receives the key of Table 7.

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
  [`0x06`], [A literal of datatype `xsd:string`, valid or not, whose lexical form has at
    most 30 bytes in UTF-8 and contains no U+0000.], [The bytes of the lexical form.],
  [`0x07`], [Any other literal of datatype `xsd:string`.], [The first 30 bytes of the
    lexical form, or all bytes if shorter.],
  [`0x08`], [A valid `xsd:date` without a timezone and with a year from `0001` to
    `9999`.], [8 bytes: the days from `1970-01-01` to the date, plus $2^63$.],
  [`0x7F`], [Any other valid literal of the datatypes above, for example a decimal with 19
    fractional digits after trailing zeros are removed, `NaN`, a date-time in the year
    `10000` or a date with a timezone.], [All zero.],
  [`0x00`], [Any other literal: one with a language tag, one of another datatype, or one
    whose lexical form is invalid for its datatype.], [All zero.],
)

Table 7: classes and payloads of the extended key profile.

A lexical form is #emph[valid] when it is, character for character, in the lexical space
of its datatype in #cite("XMLSCHEMA11-2"). For `xsd:string` this document takes the
`Char` production of #cite("XML11"): the space holds the strings whose characters all
match it, which among Unicode scalar values excludes exactly U+0000, U+FFFE and U+FFFF. Classes `0x06` and `0x07` assign bytes to every `xsd:string` literal
and so do not establish its validity. A literal of a datatype derived from `xsd:integer`
is valid when, in addition, its value lies in the value space of that datatype. Those
datatypes are the built-in types derived from `xsd:integer` in sections 3.4.14 to 3.4.25
of #cite("XMLSCHEMA11-2"). Dates follow the proleptic Gregorian
calendar. The payload of class `0x01` for the lexical form `-0` is that of zero. Class
`0x06` orders strings by code point, which is the order of their UTF-8 bytes.

#rid("MRK-11")
In Hashing (@sec-mrk-hashing), the members `eddsa-sha256-merkle-2026` and
`schnorr-poseidon2-merkle-2026` #strong[MUST] apply the #dfn[legacy timezone reading] to
a lexical form of `xsd:dateTime` or `xsd:date` that ends in `Z` followed by `hh:mm`.
Under it, Table 7 reads and validates, in place of that lexical form, the temporary
string in which this final `Z` becomes `+`. When the member's key profile reaches
Table 7, validity of the whole temporary string, including the range of the offset and
the calendar date, decides between the valid rows of Table 7 and class `0x00`. The term encoding keeps the original lexical form.
The other members read timezones as #cite("XMLSCHEMA11-2") defines them.

The two identifiers were published with this reading, and it affects the leaf of a
literal with such a timezone where it changes the assigned key.

=== Using keys <sec-mrk-key-use>

These requirements apply to the computation of a proof method.

#rid("MRK-9") The computation #strong[MUST] obtain a literal's value from its
lexical form, datatype IRI, and language tag and base direction where present, or use
its comparison key after a #dfn[key check].
For that check, derive the class and payload by Table 7 under the member's key
profile, using the timezone grammar of #cite("XMLSCHEMA11-2") for every member.
Require equality of all 31 bytes with the key in the term encoding. After a failed
check the computation #strong[MUST NOT] use that key. For literals supplied outside
leaves, such as query constants and computed values, the method specification
#strong[MUST] name a key profile. The computation #strong[MUST] derive each key that it
uses for such a literal by Table 7 under that profile. The creation instant
(#rref("MRK-52")) and the constants of a selector, the test by which a range opening
chooses consecutive quads of the index tree (#rref("MRK-55")), have their own
derivation rules.

#rid("MRK-12") The computation #strong[MUST] compare two keys as values only
within one class. Within any one of `0x01` through `0x06`, comparison of the
unsigned payloads gives the results of `=`, `!=`, `<`, `>`, `<=` and `>=` in
#cite("SPARQL12-QUERY"). Within `0x08` it gives the results of those operators on
`xsd:date` under Definition 2 of #msec("sec-answers"). For two `0x06` keys this holds
only when both lexical forms are valid, and the computation #strong[MUST] establish
that validity before it compares the payloads. For index order and the
selectors of @sec-mrk-partial, the computation compares whole keys as integers
across classes. That order serves only to locate quads.

#rid("MRK-13") For the six operators on two checked `0x07` keys with different
payloads and valid lexical forms, the computation #strong[MUST] use the order of the
payloads. In every other case outside #rref("MRK-12") it #strong[MUST] evaluate from
the lexical forms, datatype IRIs, language tags and base directions according to Definition 2, including its
error rules, or refuse the case as declared under #mreq("VCQ-ANS-6"), which states when
`Prove` then raises `RESULT_NOT_PROVABLE_ERROR`. The cases covered here
include equal `0x07` payloads, a string whose validity the computation has not
established, either key in `0x00` or `0x7F`, different classes, a failed key check and
operations other than the six comparisons. Expression evaluation, including a filter,
follows these two rules alone.

Where the computation orders values by the value order of #msec("sec-canonical-result")
rather than evaluating an operator, payload order within `0x01` and within `0x02` is the
order by exact value that the value order gives numeric literals. For any other pair of
valid numeric literals other than `NaN` in that order, the computation #strong[MUST]
compare their exact values from the lexical forms, never values after numeric type
promotion, or refuse the case as declared under #mreq("VCQ-ANS-6"). For example,
`"1.00000001"^^xsd:decimal` and `"1.0"^^xsd:float` are equal under `=` after promotion,
and the decimal follows the float in the value order.

#rid("MRK-14") For RDF term equality, including `sameTerm`, joins and `DISTINCT`,
the computation #strong[MUST] apply the term equality of #cite("RDF12-CONCEPTS") to
every operand, including query constants and computed terms. Two terms are equal when
their kinds agree and, within a kind, their IRI strings agree, they are one blank node
label in one scope, their lexical forms, datatype IRIs, language tags compared without
regard to case and base directions agree, or, for triple terms, their components are
equal in turn. A case that the method does not evaluate, such as an operand with a triple
term, #strong[MUST] be refused as declared under #mreq("VCQ-ANS-6"). By the renaming in
Definition 1 of #msec("sec-input"), blank nodes from two credentials differ even when
their canonical labels agree. A function
with argument compatibility rules, such as `STRSTARTS`, #strong[MUST] apply
those rules before reading a key.

#note[For example, `"1"^^xsd:integer` and `"1.0"^^xsd:decimal` have one key and
are two RDF terms. A join distinguishes them. The `=` comparisons in `IN` and
`NOT IN` use their values.]

The graph names $g_i$ in Definition 1 are blank nodes that also occur as subjects
of verified-issuer triples. The method defines their representation under
#mreq("VCQ-DAT-2"). The graph name `vcq:verifiedIssuers` is an IRI and is the
same term as that IRI in a leaf.

=== Why the key is in the leaf <sec-mrk-key-leaf>

This section is non-normative.

The comparison key is the last component of a literal's term encoding (Table 5), and a
quad hash covers the term encodings of its four components. Through the leaf and the
root, the signed message therefore fixes one key for each literal of the credential.
This has the following effects.

- Every party that computes a leaf supplies the key: the issuer in Create Proof, the
  holder in Verify Proof, and an opening. A leaf computed with another key has another
  digest, unless the hash collides, and leads to another signed message, under which the
  signature check fails. All parties thus work with the key that the issuer computed.
- The rules that give a key are part of the member. A change to Table 7, such as a new
  class, changes leaves and takes a new identifier, which is why the two key profiles
  have different identifiers.
- A term is authenticated with its key. The Poseidon2 profile hashes the key beside
  an inner digest of the term's other encoding bytes, and computes the term identity,
  the digest used to compare RDF terms within a credential, from the same inner digest
  without the key (#rref("MRK-20"), which gives the
  default-graph marker fixed values). A join compares RDF terms, which the term identity
  and, for a blank node, the scope of #rref("MRK-14") determine.

The issuer's signature shows that the issuer attached the key. Verify Proof recomputes the
issuer's key under the member's key profile and timezone reading (#rref("MRK-10") and
#rref("MRK-11")). To compare literal values by stored keys, the computation checks the keys
under the timezone grammar of #cite("XMLSCHEMA11-2") in the key check of #rref("MRK-9") and
applies #rref("MRK-12") or #rref("MRK-13") to the pair. #rref("MRK-55") specifies which
keys to check for index ordering. A literal outside the leaves, such as a query constant, takes its key from
the derivation rule of #rref("MRK-9"). Whether the leaves of the
provisional member cover the key is Issue 1 (@sec-mrk-index).

== SHA-256 profiles and their signed message <sec-mrk-sha>

Both profiles use SHA-256 #cite("FIPS180-4"). Write `name` for the ASCII bytes
of the member identifier and quoted strings for their ASCII bytes. Term encodings
use the member's key profile. Compare digests as unsigned 32-byte big-endian
integers. The position `i` of a quad is its position after sorting by quad hash.

#rid("MRK-15") In the #dfn[original SHA-256 profile] the processor or opening
#strong[MUST] compute the following quad hash, place quads in strictly increasing
order of that hash and use the hash itself as the leaf.

```
q = SHA-256(0x00 || enc(s) || enc(p) || enc(o) || enc(g))
```

#rid("MRK-16") In the #dfn[salted SHA-256 profile] the processor or opening
#strong[MUST] order quads by strictly increasing `q_i` and compute the salt
and leaf at each position `i` as follows. The keyed hash is HMAC with SHA-256
#cite("RFC2104"), keyed by the tree salt `salt`.

```
q_i    = SHA-256(name || "/quad" || 0x00 ||
                 enc(s) || enc(p) || enc(o) || enc(g))
salt_i = HMAC-SHA-256(key = salt,
                      data = name || "/leaf-salt" || 0x00 || u32(i))
leaf_i = SHA-256(name || "/leaf" || 0x00 || q_i || salt_i)
```

#rid("MRK-17") For both profiles the processor or opening #strong[MUST] require
$1 <= n < 2^32$ and append leaves of 32 zero bytes up to the least power of two
at least `n`. It #strong[MUST] replace each successive pair at a level by
`SHA-256(0x01 || left || right)` at the next level until one value remains.
That value is `root`. For one leaf the root is the leaf.

The bytes `0x00` and `0x01` distinguish the inputs for original-profile quad
hashes and inner nodes, as in #cite("RFC6962").

#rid("MRK-18") With `c` the SHA-256 digest of the canonical proof configuration
(@sec-mrk-config), the signed message of a SHA-256 member #strong[MUST] be

```
SHA-256(name || 0x00 || salt || u32(n) || root || c)
```

== Poseidon2 profile <sec-mrk-poseidon>

This profile processes numbers in the prime field whose modulus `r` is the order
of the BN254 group.

#text(size: 9pt)[`r = 21888242871839275222246405745257275088548364400416034343698204186575808495617`]

A field element is represented by the integer from `0` through `r - 1`
in its residue class. Arithmetic takes place modulo `r`. Comparisons use the
representative integers. The byte encoding is 32 bytes big-endian.

#rid("MRK-19") The processor or opening #strong[MUST] compute the field hash
`P` and the byte hash `B` as follows. A #dfn[permutation] rearranges the set
of possible states one-to-one. Here `pi` is the Poseidon2 permutation
#cite("POSEIDON2") on four field elements with power function (S-box) $x^5$,
8 external rounds and 56 internal rounds. Use the matrices and round constants
of `poseidon2_permutation` in #cite("NOIR").

To compute `P(a_1, ..., a_m)` on $m$ field elements, $1 <= m < r$, use a #dfn[sponge],
which adds successive groups of inputs to a state and permutes the state after
each group.

+ Initialize the state to $(0, 0, 0, m dot 2^64)$.
+ For every complete group of three inputs, in order, add them respectively
  to the first three state elements and apply `pi` to the whole state.
+ If one or two inputs remain, add them to the first one or two elements,
  respectively, and apply `pi` once.
+ Return the first element.

For `B(d, b)`, with a #dfn[domain] `d` that distinguishes one use of the hash from
another, let `ell` be the byte length of `b`, $0 <= ell < r$. Split `b` from the start
into groups of 31 bytes, using the remaining bytes for the last group. Read
each group as an unsigned big-endian integer `c_j`. Return
`P(d, ell, c_1, ..., c_k)` for these `k` groups. The empty byte string gives
`P(d, 0)`.

The initial fourth element distinguishes input lengths. Each group enters
the first three elements directly and reaches the fourth through `pi`.
@sec-mrk-vec-poseidon gives a value of `pi`.

Each of the following domain names denotes the unsigned big-endian integer of its
eight ASCII bytes.

```
MS26TERM  MS26TYPE  MS26LANG  MS26QUAD  MS26SALT
MS26LEAF  MS26NODE  MS26SUIT  MS26META  MS26MESG
ZKSIG_C1
```

#note[The Poseidon2-BN254 in-proof hash in #msec("sec-in-proof-hash") also
uses #rref("MRK-19"), with `VCQDIGST` for byte strings or a method's own
domain under #mreq("VCQ-HASH-1"). The member fixes the hashes inside the
issuer proof independently of that choice.]

#rid("MRK-20") For an IRI, blank node or literal `t` of kind `kappa`, the
processor or opening #strong[MUST] compute the #dfn[term hash] `encF(t)` and
#dfn[term identity] `id(t)` below. Here `k(t)` is the comparison key read as
a 31-byte unsigned big-endian integer for a literal and zero otherwise.

```
encF(t) = P(kappa, B(MS26TERM, enc'(t)), k(t))
  id(t) = P(kappa, B(MS26TERM, enc'(t)))
```

For the default-graph marker, both values #strong[MUST] be
`P(0, B(MS26TERM, 0x00), 0)`. The #dfn[datatype identifier] of a literal
#strong[MUST] be `B(MS26TYPE, b)` on the UTF-8 bytes `b` of its datatype IRI.
The #dfn[language identifier] #strong[MUST] be `B(MS26LANG, b)` on the UTF-8
bytes of its tag, using the empty string for an absent tag.

Inside one credential equal identities imply equal terms or a collision of `P`.
Blank nodes from separate credentials can have equal labels and identities.
Their scopes distinguish them under #rref("MRK-14").

#rid("MRK-21") A processor and a whole-tree opening #strong[MUST] require
$1 <= n < 2^32$, place the quads in strictly increasing order of quad hash `q_i`, and
compute the tree as follows with tree salt `sigma` a field element. A path or range
opening #strong[MUST] apply the formulas for `q_i`, `sigma_i`, `leaf_i` and `node` at
the positions that it reads (#rref("MRK-54"), #rref("MRK-55")).

```
q_i     = P(MS26QUAD, encF(s), encF(p), encF(o), encF(g))
sigma_i = P(MS26SALT, sigma, i)
leaf_i  = P(MS26LEAF, q_i, sigma_i)
node    = P(MS26NODE, left, right)
```

Append zero field elements as leaves up to the least power of two at least
`n`. Combine consecutive pairs with `node` at each level until the root remains.
A single leaf is its own root.

#rid("MRK-22") For `schnorr-poseidon2-merkle-2026` and `lms-poseidon2-merkle-2026` the
signed message #strong[MUST]
be the 32-byte encoding of `m` below. Take `c_1` and `c_0` to be the first and
last 16 bytes, respectively, of the SHA-256 digest of the canonical proof
configuration, each read as an unsigned big-endian integer.

```
suite = B(MS26SUIT, identifier)
meta  = P(MS26META, e_created, e_key, e_method)
m     = P(MS26MESG, suite, sigma, n, root, c_1, c_0, meta)
```

Use the ASCII bytes of the member identifier for `identifier`. The inputs to
`meta` are as follows.

- `e_created` is the term hash of the object literal of the configuration's
  `created` quad, or zero if absent.
- `e_key` is the term hash of an `xsd:string` literal whose lexical form is the
  Multikey encoding of the public key used to verify the issuer signature.
- `e_method` is the term hash of the object IRI of the required
  `verificationMethod` quad.

The #dfn[metadata digest] `meta` binds these three terms. A computation given
the terms can recompute it and use them when it takes only the configuration digest
as an input, in which case the verifier relies on the issuer for the form of the
configuration (#rref("MRK-52")). A
holder key encoded as a `sec:multibase` literal under `sec:publicKeyMultibase`, as for
#mreq("VCQ-CHK-3"), has class `0x00`.

=== Schnorr signature over Baby Jubjub <sec-mrk-schnorr>

A Schnorr signature links a point chosen for one signature to the public key
through a hash of both points and the message. The points lie on the Baby Jubjub
curve #cite("BABYJUBJUB"), here in the form $x^2 + y^2 = 1 + d x^2 y^2$ over
the field of @sec-mrk-poseidon.

#[
#set text(size: 8.8pt)
#table(
  columns: (auto, 1fr), inset: 3pt,
  [$d$], [`9706598848417545097372247223557719406784115219466060233080913168975159366771`],
  [$G_x$], [`19698561148652590122159747500897617769866003486955115824547446575314762165298`],
  [$G_y$], [`19298250018296453272277890825869354524455968081175474282777126169995084727839`],
  [$L$], [`2736030358979909402780800718157159386076813972158567259200215660948447373041`],
)
]

The neutral point is $(0,1)$. Addition of points uses field arithmetic.

$ (x_1, y_1) + (x_2, y_2) =
  ((x_1 y_2 + y_1 x_2)/(1 + d x_1 x_2 y_1 y_2),
   (y_1 y_2 - x_1 x_2)/(1 - d x_1 x_2 y_1 y_2)) $

#dfn[Scalar multiplication] $k Q$ sums $k$ copies of point $Q$, taking the
empty sum to be the neutral point. The point $G = (G_x, G_y)$ generates a
subgroup of prime order $L$. The whole curve has $8 L$ points. A point $Q$
belongs to the subgroup exactly when $L Q = (0, 1)$. In that subgroup $k Q$
depends on $k$ modulo $L$. The private key is an integer $0 < a < L$ and the
public key is $A = a G$.

#rid("MRK-23") To sign the field element `m`, the signer #strong[MUST] choose
a secret #dfn[nonce], an integer $0 < k < L$ used in forming the signature.
It #strong[MUST] draw `k` uniformly from 1 through `L - 1` with a cryptographically
secure generator afresh for each signature, or derive it by applying a
#dfn[pseudorandom function] keyed by the private key to the message. Such a
function gives a deterministic result for each input that appears random to a
party lacking the key. The signer #strong[MUST] keep `k` secret and return
the pair `(R, s)` given by

```
R = kG
e = P(0x5a4b5349475f4331, R_x, R_y, A_x, A_y, m) mod L
s = (k + e a) mod L
```

The hexadecimal integer is the domain `ZKSIG_C1` (@sec-mrk-poseidon) of the
#dfn[challenge] `e`, the scalar
computed from the two points and message. To verify, recompute `e`. The signature
check #strong[MUST] accept exactly when `A` passes #rref("MRK-3"), `R` lies on
the curve in the order-`L` subgroup and differs from `(0, 1)`, $0 <= s < L$,
and $s G = R + e A$.

#rid("MRK-40") The signature bytes #strong[MUST] consist of `R_y` as 32 bytes
little-endian with the most significant bit of the last byte set exactly when
`R_x > r - R_x`, followed by `s` as 32 bytes little-endian. Decoding
#strong[MUST] follow these steps and refuse the signature on any failure.

+ Let `b` be the most significant bit of byte 31. Clear that bit and read bytes
  0 through 31 little-endian as `y`. Require `y < r`.
+ In the field compute $u = (1 - y^2)/(1 - d y^2)$. Require a square root of
  `u` and take the root `x` with `x <= r - x`.
+ If `b` is one, replace `x` by `r - x`. Set `R = (x, y)`.
+ Read bytes 32 through 63 little-endian as `s`. Require `s < L`.

=== Stateful hash-based signature over Poseidon2 <sec-mrk-hbs>

The member `lms-poseidon2-merkle-2026` signs with a stateful hash-based signature whose
structure follows the Leighton-Micali scheme of #cite("RFC8554") and #cite("SP800-208"),
with every hash computed by `P` of @sec-mrk-poseidon. Those documents fix other hash
functions, so this signature conforms to neither. A one-time key consists of 132
secret #dfn[chain starts]. Three hash steps applied to each start give the chain ends
from which the one-time public key is computed. A signature discloses, on each chain, the
value after the number of steps that one digit of a randomised message digest or of its
checksum fixes. Any later value on a chain follows from a disclosed value by further hash
steps. For the same one-time key, a randomised digest that differs from the signed one
requires an earlier value than the disclosed one on at least one chain (sections 4.4 and
9.3 of #cite("RFC8554")). Forging a signature with the leaf of an existing signature, on a
message with another digest, thus needs a value that the existing signature did not
disclose. Premise HBP (@sec-mrk-pq) states the hash assumptions under which computing it is infeasible.
The public key is the pair of a #dfn[key identifier] `I`, an integer
$0 <= I < 2^128$, and the root `T` of the signature tree, of height 20 with $2^20$ leaf
positions. Its nodes are numbered from the root `1`: node `u` has children `2u` and
`2u + 1`, and node $2^20 + q$ is leaf `q` of the signature tree, with the
#dfn[leaf index] `q`. At a position `q` where the issuer created a one-time key, leaf `q`
holds a hash of its one-time public key `K_q`. A subtree with no such position can be
represented by its root alone, derived under #rref("MRK-61").

A #dfn[tweak] packs `I`, a position `a` below $2^32$, a chain index `i` below $2^16$, a
step `j` below $2^8$ and a #dfn[domain byte] `d` into one field element. Every hash of
the signature tree and of the signature check takes a tweak as its first input.

```
tweak(a, i, j, d) = I + 2^128 (a + 2^32 (i + 2^16 (j + 2^8 d)))
```

The domain bytes are `0x00` for a chain step, `0x80` for a one-time public key, `0x81` for
the message digest, `0x82` for a leaf and `0x83` for an inner node. The #dfn[digits] of a
field element `Q` with representative integer $Q'$ are 132 integers from 0 to 3. For
$0 <= k < 127$, digit $a_k$ is $floor(Q' slash 4^k) mod 4$. With the #dfn[checksum]
$S = sum_(k=0)^(126) (3 - a_k)$, digit $a_(127+t)$ is $floor(S slash 4^t) mod 4$ for
$0 <= t < 5$.

In a signature `(q, C, y_0, ..., y_131, p_0, ..., p_19)`, `q` is the leaf index, `C`
the #dfn[randomiser], $y_i$ the value disclosed on chain `i` and $p_l$ the sibling at
level `l` of the path from leaf `q` to the root.

#rid("MRK-59") Given a public key `(I, T)`, a field element `m` and a signature
`(q, C, y_0, ..., y_131, p_0, ..., p_19)` decoded by #rref("MRK-60"), the signature check
#strong[MUST] accept exactly when these steps end with `x` equal to `T`.

+ Compute `Q = P(tweak(q, 0, 0, 0x81), C, m)` and its digits $a_0, ..., a_131$.
+ For each chain `i` set `z_i = y_i`, then for `j` from $a_i$ through 2 in turn replace
  `z_i` by `P(tweak(q, i, j, 0x00), z_i)`.
+ Compute `K = P(tweak(q, 0, 0, 0x80), z_0, ..., z_131)`.
+ Set $u = 2^20 + q$ and `x = P(tweak(u, 0, 0, 0x82), K)`.
+ For `l` from 0 through 19 in turn, set `x` to `P(tweak(v, 0, 0, 0x83), x, p_l)` if
  `u` is even and to `P(tweak(v, 0, 0, 0x83), p_l, x)` if `u` is odd, where
  $v = floor(u slash 2)$, then set `u` to `v`.

#rid("MRK-60") The signature bytes #strong[MUST] consist of `q` as 4 bytes big-endian,
followed by `C`, `y_0` through `y_131` and `p_0` through `p_19`, each a field element as
32 bytes big-endian. Decoding #strong[MUST] refuse the signature unless $q < 2^20$ and
every field element is below `r`.

The signer's private key is a secret seed from which, with `I`, it derives the chain
starts and randomisers. For leaf `q` with chain starts $x_0, ..., x_131$, chain end $z_i$ is $x_i$
after the steps `j` = 0, 1 and 2 of #rref("MRK-59"), the one-time public key is
`K_q = P(tweak(q, 0, 0, 0x80), z_0, ..., z_131)` and leaf `q` has the value
`P(tweak(2^20 + q, 0, 0, 0x82), K_q)`. Inner node `u` has the value
`P(tweak(u, 0, 0, 0x83), v[2u], v[2u + 1])`, where `v[2u]` and `v[2u + 1]` are the values
of its children. `T` is the value of node 1. An issuer that creates one-time keys at part
of the leaf positions represents each subtree with no such position by one root derived
under #rref("MRK-61"), and that subtree signs nothing. To sign `m` with leaf `q`, the signer computes a randomiser `C`, the
digits $a_i$ of `Q = P(tweak(q, 0, 0, 0x81), C, m)` and each `y_i` as $x_i$ after the steps
`j` from 0 below $a_i$. The path $p_0, ..., p_19$ holds the values of the siblings of the
nodes from leaf `q` up to a child of the root. A second message signed with one leaf can
disclose, on some chain, a value earlier than the first signature did, from which
signatures under that leaf on further messages can follow.

#rid("MRK-61") The issuing processor of `lms-poseidon2-merkle-2026` #strong[MUST] draw `I`
uniformly from the integers below $2^128$ and a seed uniformly from the field elements
below `r` for each key, and #strong[MUST] keep the seed secret. It #strong[MUST] derive
each chain start, each randomiser and each pseudorandom subtree root with a pseudorandom
function (#rref("MRK-23")) keyed by that seed, on inputs that differ for each purpose and
each position and from which the purpose and the position can be recovered: for a chain
start `I`, the leaf index and the chain index; for a randomiser `I`, the leaf index and
the message; for a subtree root `I` and the node number.

It #strong[MUST] keep for each key one record, the next usable leaf index, in durable
storage that is protected against rollback and shared by every signer holding the key, and
#strong[MUST] set that record to 0 once, when it generates the key. Key generation can
compute and store the chain starts, the chain ends, the one-time public keys, the nodes
of the signature tree and the subtree roots. A signer that expects the record to hold `e`
#strong[MUST] choose a leaf `q` with $e <= q$ under which a one-time key exists, and
#strong[MUST] perform one atomic operation that compares the record with `e` and, only on
equality, durably sets it to `q + 1`. A signer #strong[MUST NOT] derive the randomiser for
leaf `q`, select the chain values to disclose or assemble a signature with leaf `q` before
that operation has succeeded. A signer #strong[MUST NOT] use the reservation of leaf `q`
outside the signing operation whose atomic operation succeeded or for more than one
signature\; if that signing operation ends without the signature, leaf `q` stays unused.
A signer #strong[MUST NOT] sign with a leaf below `e` or with a leaf that its operation
skipped. A
signer #strong[MUST] refuse to sign under #rref("MRK-48") when the record differs from `e`,
is missing, or cannot be read or written with certainty, or when no leaf at or above `e`
has a one-time key. The processor #strong[MUST NOT] restore the record, or the private key
with its record, from an earlier copy.

== Indexed Poseidon2 member <sec-mrk-index>

The #dfn[indexed member], `schnorr-poseidon2-merkle-pos-2026`, uses the functions
of @sec-mrk-poseidon and the extended key profile. It builds two trees over the
same quads. The second lets a method read all the quads for a predicate, for a
predicate and object, or for a predicate and an interval of object values in class
`0x01` (decimals and integers) or `0x08` (dates without a timezone)
(@sec-mrk-partial). The message also covers the issuer, so the method can authorize the
issuer when it reads only part of the tree.

This member is provisional and at risk. The identifier becomes final with the
resolution of Issue 1.

#rid("MRK-58") The issuing processor #strong[MUST] refuse issuance and Hashing
#strong[MUST] fail unless the canonical quads meet all four conditions.

+ Every quad is in the default graph. Each predicate differs from `vcq:verifiedIssuer`.
+ Exactly one node has type `cred:VerifiableCredential`. It has exactly one
  `cred:issuer` value, an IRI, and at least one `cred:credentialSubject` value.
+ Every literal object has a key class other than `0x02` and `0x7F`.
+ The quads have pairwise distinct index keys as defined in #rref("MRK-53").

Conditions 1 and 2, with steps 4 and 5 of Transformation, establish steps 4 and 5 of
Convert Payload (#msec("sec-conversion")) for the whole credential, whatever subset the
computation reads. The graph test of step 4 concerns quads: it requires every quad to be
in the default graph and ignores a named graph that holds no triple, which the canonical
quads do not represent. Condition 3 keeps the matches of an interval comparison
(`<`, `<=`, `>` or `>=`) with a class `0x01` or `0x08` constant within its
class. A `0x7F` value can satisfy a bound while falling outside the value order
of the keys. SPARQL can also compare a `0x02` value with a `0x01` constant,
so an interval confined to `0x01` could miss a match. Two distinct quads can
violate condition 4 only through a collision of `P`.

#rid("MRK-53")
The #dfn[primary tree] #strong[MUST] be the tree of #rref("MRK-21"), with the root
`root_0`. The #dfn[index key] of a quad `(s, p, o, g)` is the tuple

```
(id(p), k(o), id(o), id(s), id(g))
```

of the term identities and the comparison key `k(o)` of #rref("MRK-20"), which is 0 for an
object other than a literal. Index keys are compared as integers component by component,
from the first. The #dfn[index tree] #strong[MUST] hold the same quads in strictly
increasing order of their index keys. Its leaf at position `j` #strong[MUST] be

```
P(MS26LEAF, q, P(MS26SALT, sigma, j))
```

for the quad hash `q` of the quad at that position, with the padding and the inner nodes
of #rref("MRK-21")\; its root is `root_1`. The #dfn[issuer digest] is
`iota = B(MS26TERM, enc'(i))` for the IRI `i` that is the value of `cred:issuer` in
#rref("MRK-58"). The signed message #strong[MUST] be the 32 bytes of the field element

```
m = P(MS26MESG, suite, sigma, n, P(root_0, root_1, iota), c_1, c_0, meta)
```

with `suite` computed from the member's identifier and the other values as in
#rref("MRK-22").

The comparison key precedes the object's identity in the index key, and the first byte
of a key is its class. Within one predicate the quads are therefore ordered by class and,
inside each class, by payload. Inside the classes `0x01` to `0x05` and `0x08` this is the
order of the objects' values. Inside `0x06` it is the byte order of the lexical forms,
which is the value order for valid strings (#rref("MRK-12")). The quads whose objects lie
in one interval of values of class `0x01` or `0x08`, the classes of a selector interval,
are therefore neighbours. The issuer
digest is the inner digest of the issuer's term identity and term hash,
`id(i) = P(1, iota)` and `encF(i) = P(1, iota, 0)` for the kind byte 1 of an IRI, so
a computation that holds `iota` computes both without opening the quad that states the
issuer.

The signed message states, through the member's identifier, that the index tree is sorted
by index key over all `n` quads. Verify Proof recomputes the tree and so checks the order
for the holder. A verifier that accepts a range opening takes the order on the issuer's
word, as it takes the number `n` (@sec-mrk-partial).

#issue(1)[
  The term hash of this member is that of #rref("MRK-20"), which covers the comparison
  key, as in `schnorr-poseidon2-merkle-2026`, and the change under review keeps it.
  Whether it stays so is open. Under the alternative the term hash equals the term
  identity and the key leaves the quad hash. A computation derives keys by
  #rref("MRK-9") under both proposals, and the index key holds `k(o)` under both, so a
  new key class can still change the order of the index tree, the positions and salted
  leaves in it, `root_1` and the signed message, and can change admission under
  #rref("MRK-58"). A comparison of admission, order and signed encodings under both
  proposals, a decision, and test vectors for the member close this issue.
  #rref("MRK-57") governs every change to an encoding.
]

= Algorithms <sec-mrk-algorithms>

#rid("MRK-41")
For the given inputs and declared limits, the processor #strong[MUST] make each random
draw as specified and return only the output or error that the steps prescribe.
"Require" in a step means that the step fails when the condition is false. A failing step
raises the error that its algorithm names. An error ends the algorithm. Each calling
algorithm in this section propagates the same error except as specified in step 3 of
Verify Proof. Where
Proof Configuration performs steps of Transformation, a failure raises the error of Proof
Configuration. Errors carry the types of #cite("VC-DATA-INTEGRITY"), section 4.7.

== Instantiate Cryptosuite <sec-mrk-instantiate>

#rid("MRK-42") Given a map `options`, the processor #strong[MUST] return the
`cryptosuite` structure determined by these steps.

+ Let `cryptosuite` be an empty structure.
+ If `options.type` differs from `DataIntegrityProof` or `options.cryptosuite`
  fails to identify an implemented member, return `cryptosuite`. Otherwise let the
  #dfn[selected member] be the member that `options.cryptosuite` identifies.
+ Set `cryptosuite.createProof` to an algorithm that, given an input document
  `inputDocument` and proof options `proofOptions`, raises `PROOF_GENERATION_ERROR` if
  `inputDocument` has a member `proof` and otherwise returns Create Proof
  (#rref("MRK-43")) of the selected member with `inputDocument` as `unsecuredDocument`
  and `proofOptions` as `options`. Set `cryptosuite.verifyProof` to Verify Proof of the
  selected member.
  For an operation the processor
  lacks, set the operation to an algorithm that raises `PROOF_GENERATION_ERROR`
  for creation or `PROOF_VERIFICATION_ERROR` for verification.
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

#rid("MRK-44") Given a secured data document `securedDocument` and an optional
public key `publicKey`, the verifying processor #strong[MUST] return a
verification result by these steps. Its fields are `verified` (a boolean),
`verifiedDocument` (a map or null), and `signedMessage` and `signatureValue`
(byte strings or null). The error is `PROOF_VERIFICATION_ERROR`, subject to step 3.

+ Require a single map at `securedDocument.proof`, raising
  `PROOF_VERIFICATION_ERROR` if absent or of any other form. Let `proof`
  be that map.
+ Copy `securedDocument` to `unsecuredDocument` omitting `proof`. Copy `proof`
  to `proofOptions` omitting `proofValue`.
+ Perform steps 4 through 11. If Transformation raises an error or the
  conversion in step 4 of Proof Configuration fails, raise
  `PROOF_TRANSFORMATION_ERROR`. On any other failure, including any other
  error from a called algorithm, return `verified` false with all three
  remaining fields null.
+ Require that `proof` meets #rref("MRK-39") for this member, including the
  purpose `assertionMethod` and the absence of `expires` and every unlisted member.
  Require that the length of `proof.proofValue` in characters, multibase header
  included, is within the processor's limit of #rref("MRK-28").
+ Decode `proof.proofValue` as a base58-btc multibase encoding (@sec-mrk-vm). Require #rref("MRK-4")
  and #rref("MRK-5") as applicable. Split the proof bytes into `signature`
  and `salt` according to Table 4.
+ If `publicKey` was omitted, run Retrieve Verification Method (section 3.3 of
  #cite("CID")) with `proofOptions.verificationMethod`, the verification
  relationship `assertionMethod` and the processor's dereferencing options.
  Require a Multikey and decode its `publicKeyMultibase` by Table 3 to obtain
  `publicKey`.
+ Require that `publicKey` has the member's algorithm and passes #rref("MRK-3").
+ Let `quads` be Transformation of `unsecuredDocument` and `proofOptions`.
+ Let `proofConfig` be Proof Configuration of `unsecuredDocument` and `proofOptions`.
+ Let `message` be Hashing of `quads`, `proofConfig`, `salt` and `publicKey`.
+ Require that Signature Verification (@sec-mrk-verification) returns true
  for the member, `message`, `signature` and `publicKey`. Return `verified`
  true, `verifiedDocument` set to `unsecuredDocument`, `signedMessage` set
  to `message` and `signatureValue` set to `signature`.

#rid("MRK-27") The verifying processor #strong[MUST] complete steps 4, 5 and 7
before starting step 8.

Step 2 of #msec("sec-profile-merkle") calls Verify Proof with the key from
`keyFor` as `publicKey` and requires that the result has `verified` true. Step 3
takes `payload`, `signedMessage` and `signatureValue` from the result's
`verifiedDocument`, `signedMessage` and `signatureValue`. For a supplied key, Verify Proof checks the key type and
validity. The caller establishes the key's relation to `verificationMethod`
and the issuer (#msec("sec-issuer-auth")).

== Transformation <sec-mrk-transformation>

#rid("MRK-45") Given the map `unsecuredDocument` and the proof options map
`options`, the processor #strong[MUST] return a set of canonical quads by these
steps. The error is `PROOF_TRANSFORMATION_ERROR`.

+ Require `options.type` to be `DataIntegrityProof` and `options.cryptosuite`
  to identify this member.
+ Require that the document's `@context` is an array of strings beginning with
  `https://www.w3.org/ns/credentials/v2`, as step 1 of Convert Payload
  (#msec("sec-conversion")) does. Convert `unsecuredDocument` to an RDF dataset using
  `toRdf` with the options of step 2 of Convert Payload, except that the document loader
  returns the processor's fixed copy of every context that the document names, directly
  or through another context, scoped and imported contexts included, retrieves nothing
  and stays within #rref("MRK-28"). When Obtain Credential Graph runs Verify Proof under
  #msec("sec-profile-merkle"), this loader is the context loader of
  #msec("sec-issuance-model"), which also requires each copy to have the digest that the
  proof method in use declares. Give each `rdf:JSON` literal converted from a value whose
  expanded type is `@json` the serialization of its JSON value under the JSON
  Canonicalization Scheme (JCS) #cite("RFC8785") as lexical form. Every other literal keeps
  the lexical form that the conversion gives it.
+ Require lossless conversion of the document as received under #mreq("VCQ-DOC-5"). For
  example, the language tag `en_US` fails this test because Object to RDF Conversion
  (section 8 of #cite("JSON-LD11-API")) returns null for that value. Section 2.4.3 of
  #cite("VC-DATA-INTEGRITY") requires an error for such a loss. Require also that the
  output is an RDF 1.2 dataset #cite("RDF12-CONCEPTS"): a literal of datatype
  `rdf:langString` has a nonempty language tag and no base direction, and a literal of
  datatype `rdf:dirLangString` has a nonempty language tag and a base direction. For
  example, a value object whose type is `rdf:dirLangString` fails this test, since a value
  object with a type has neither component.
+ Write each language tag in lower case.
+ Require that each quad meets #rref("MRK-8").
+ Canonicalize the dataset with RDFC-1.0 using SHA-256 and the canonical
  N-Quads form of Appendix A of #cite("RDF-CANON"), within #rref("MRK-28").
+ Return the quads of the canonical dataset.

#rid("MRK-28") The processor #strong[MUST] set limits on all of the following
quantities. Step 4 of Verify Proof enforces the limit on the length of `proofValue`, and
Transformation and Proof Configuration enforce the others.

- Number and total size of the named contexts.
- Number of map members and array elements in the document, or length in bytes
  where the processor receives bytes.
- Length of `proofValue` in the secured document, in characters including the
  multibase header.
- Number of distinct quads in the converted dataset.
- Length in bytes of the canonical N-Quads.
- Number of calls to Hash N-Degree Quads #cite("RDF-CANON").
- Number of permutations those calls try in total.

The processor #strong[MUST] raise the algorithm's error when a limit is
exceeded. It #strong[MUST NOT] refuse on grounds of size an input within the
limits in its conformance claim.

#issue(2)[
  RDFC-1.0 hashes quads in the N-Quads form of its Appendix A, required here
  for every member. The code for `eddsa-sha256-merkle-2026` and
  `schnorr-poseidon2-merkle-2026` uses an earlier form that escapes some
  characters differently, including U+FFFE and U+FFFF. In quads containing
  blank nodes, these characters can affect canonical labels and hence the
  signed message. Moving those implementations to Appendix A or specifying
  the earlier form under those identifiers in a later draft, with test vectors
  for the chosen form, closes this issue.
]

== Hashing <sec-mrk-hashing>

#rid("MRK-46") Given the canonical set `quads`, canonical proof configuration
bytes `proofConfig`, tree salt `salt` and public key `publicKey`, the processor
#strong[MUST] return the 32-byte signed message by these steps. The error is
`PROOF_GENERATION_ERROR`.

+ Form the term encodings of each quad under the member's key profile, applying
  #rref("MRK-10") and #rref("MRK-11").
+ Set `n` to the number of quads. Require $1 <= n < 2^32$. Compute the quad
  hashes, sort the quads by those hashes and require strictly increasing order.
+ Compute the leaves and root. For a SHA-256 member use #rref("MRK-15") or
  #rref("MRK-16") with #rref("MRK-17"). For a Poseidon2 member use
  #rref("MRK-21") with `salt` as `sigma`. For the indexed member also require
  #rref("MRK-58"), sort the same quads by index key and compute `root_1`
  and the issuer digest by #rref("MRK-53").
+ Return the message of #rref("MRK-18") for SHA-256, #rref("MRK-53") for the
  indexed member or #rref("MRK-22") for the other Poseidon2 members. Use
  `SHA-256(proofConfig)` as the configuration digest and, for each Poseidon2
  member, `publicKey` as the key for `e_key`.

== Proof Configuration <sec-mrk-config>

#rid("MRK-47") Given `unsecuredDocument` and `options` as in Transformation,
the processor #strong[MUST] return the #dfn[canonical proof configuration],
the byte string obtained by these steps. The error is `PROOF_GENERATION_ERROR`.

+ Let `proofConfig` be a copy of `options`.
+ Require that `proofConfig` contains exactly `type`, `cryptosuite`,
  `verificationMethod`, `proofPurpose` and optionally `created`, with the values
  of #rref("MRK-39") for the member.
+ Set `proofConfig.@context` to `unsecuredDocument.@context`.
+ Convert `proofConfig` by steps 2 through 6 of Transformation with `proofConfig`
  as the document.
+ Let `bytes` be the UTF-8 encoding of the resulting canonical N-Quads.
+ Require that the configuration meets #rref("MRK-29") and #rref("MRK-30").
+ Return `bytes`.

#rid("MRK-29") The configuration #strong[MUST] contain exactly one quad with
predicate `sec:cryptosuite`. Its object #strong[MUST] be the literal with the
member identifier as lexical form and `sec:cryptosuiteString` as datatype.
The configuration #strong[MUST NOT] contain a quad with predicate `sec:proofValue`.

#rid("MRK-30") The configuration #strong[MUST] consist of exactly the following
quads, all in the default graph with one common blank node as subject.

- The `sec:cryptosuite` quad of #rref("MRK-29").
- One `rdf:type` quad with object `sec:DataIntegrityProof`.
- One `sec:verificationMethod` quad with an IRI as object.
- One `sec:proofPurpose` quad with object `sec:assertionMethod`.
- At most one `http://purl.org/dc/terms/created` quad with a literal object
  of datatype `xsd:dateTime` whose lexical form is in the lexical space
  of `xsd:dateTimeStamp`.

In the Proof Configuration algorithm the verification method IRI #strong[MUST]
equal `proofConfig.verificationMethod`. The `created` quad #strong[MUST] occur
exactly when `proofConfig.created` occurs, with that string as the lexical form.

The context `https://www.w3.org/ns/credentials/v2` defines the proof terms as protected
terms within the scope of `DataIntegrityProof`. #cite("JSON-LD11") still admits a repeated
equivalent definition and an override in a property-scoped context, so this protection
limits redefinition without deciding acceptance. The exact quad set of #rref("MRK-29") and
#rref("MRK-30") and the comparisons with `proofConfig` above decide it.

== Proof Serialization <sec-mrk-serialization>

#rid("MRK-48") Given a 32-byte `message`, tree salt `salt` and key pair
`keyPair`, the issuing processor #strong[MUST] produce proof bytes by these
steps. The error is `PROOF_GENERATION_ERROR`.

+ Sign `message` with `keyPair` according to the member. Require success.
  - For Ed25519 use the pure variant of #cite("RFC8032").
  - For Schnorr read `message` as a field element, sign by #rref("MRK-23")
    and encode by #rref("MRK-40").
  - For ML-DSA-44 use the pure variant with an empty context string
    #cite("FIPS204").
  - For the hash-based signature read `message` as a field element, sign as
    @sec-mrk-hbs describes under #rref("MRK-61") and encode by #rref("MRK-60").
+ Return the signature bytes followed by `salt` encoded as in Table 4.

== Signature Verification <sec-mrk-verification>

#rid("MRK-49") Given a member, byte strings `message` and `signature`, and a
public key `publicKey`, the verifying processor #strong[MUST] return a boolean
by these steps. This algorithm reports all failures as false.

+ Return false if the message length differs from 32 bytes, the signature length
  differs from Table 4, a Schnorr signature fails decoding under #rref("MRK-40"), a
  hash-based signature fails decoding under #rref("MRK-60"), or the key has the wrong
  algorithm or fails #rref("MRK-3").
+ Return the result for this member's algorithm, using `publicKey`.
  - For Ed25519 apply #rref("MRK-31") to `message` and `signature`.
  - For Schnorr read `message` as a big-endian unsigned integer. Return false
    if it is at least `r`. Otherwise apply #rref("MRK-23") to this field element
    and the pair decoded by #rref("MRK-40").
  - For ML-DSA-44 run `ML-DSA.Verify` with `message`, `signature` and an empty
    context string #cite("FIPS204").
  - For the hash-based signature read `message` as a big-endian unsigned integer.
    Return false if it is at least `r`. Otherwise apply #rref("MRK-59") to the key
    `(I, T)` that the Multikey encodes, this field element and the decoded signature.

Check Revealed Signature Records (#msec("sec-alg-records")) calls this algorithm
with the member identified by the record's `cryptosuite`, its `signedMessage`,
its `signatureValue` and the key selected in that step.

#rid("MRK-31") For Ed25519 use the notation of section 5.1.7 of #cite("RFC8032"),
including its base point `B` and order `L`. The check #strong[MUST] split the
signature as `R || S` and return false if the little-endian integer `S` is at
least `L`, `R` fails to decode or the decoded point has order at most 8.
Let `A` be the public key point. Read `SHA-512(R || publicKey || message)`,
using the received bytes of `R` and the public key, as a little-endian integer
and reduce it modulo `L` to obtain `k`. The check #strong[MUST] return true
exactly when the encoding of `[S]B - [k]A` equals the received bytes of `R`.

== Whole-tree opening <sec-mrk-opening>

A whole-tree opening repeats Hashing inside a proof method's computation
for all quads of one credential. It takes either the canonical proof configuration
or, under the conditions below, its digest. The computation uses the returned
quads to evaluate the query.

#rid("MRK-50") The opening #strong[MUST] perform the following steps and accept
only if every step succeeds. Its inputs are

- `quads`, the `n` quads in the order of the member's tree, which for the indexed member
  is its primary tree, with the components of each term encoding,
- the tree salt `salt` and the issuer's public key `publicKey`,
- either `config`, the canonical proof configuration bytes, or `c`, their
  SHA-256 digest, as specified in #rref("MRK-52"),
- for a Poseidon2 member, `created` (a literal or absent) and `method` (an IRI),
- in hidden mode, the signature bytes `signature`,
- for the indexed member, when step 3 takes them as inputs, `root_1` and the issuer
  digest `iota` together.

The outputs are `quads` and the signed message `message`.

+ Require that `publicKey` has the member's algorithm and passes #rref("MRK-3").
+ For a #dfn[checked configuration], require `config` to be the canonical N-Quads
  of a configuration meeting #rref("MRK-29") and #rref("MRK-30"). Compute
  `c = SHA-256(config)`. Take from `config` the object IRI of its
  `verificationMethod` quad and the object literal of its `created` quad, which is
  absent when that quad is. For a Poseidon2 member require `method` and `created` to
  equal these, `created` being absent exactly when the literal is.
+ Form the term encodings as step 1 of Hashing does, except that the key of each
  literal is either derived by #rref("MRK-10") and #rref("MRK-11") or taken as an
  input. A key taken as an input is the key of the term encoding and serves a value
  comparison only after the key check of #rref("MRK-9"). Set `n` to the number of
  quads, require $1 <= n < 2^32$, compute the quad hashes and require that they
  strictly increase in the supplied order, without sorting. Compute the leaves and
  root of the member's tree as step 3 of Hashing does. For the indexed member either
  compute `root_1` and the issuer digest as step 3 of Hashing does, including the
  check of #rref("MRK-58"), or take both as private inputs. In the second case the
  order of the index tree, the equality of its quads with those of the primary tree
  and #rref("MRK-58") rest on the issuer's word (@sec-mrk-partial).
+ Compute `message` by #rref("MRK-18") with `c` for a SHA-256 member. For a
  Poseidon2 member use #rref("MRK-22") or #rref("MRK-53") with the two halves
  of `c`, `publicKey`, `created` and `method`.
+ In hidden mode require Signature Verification to return true for this member,
  `message`, `signature` and `publicKey`. In revealed mode make `message`
  a public input. The method proof then shows the correspondence between the
  credential and its revealed signature record that S1 of #msec("sec-statement")
  states (#mreq("VCQ-MOD-2")), and the verifier service performs the check in
  #msec("sec-alg-records").
+ Return `quads` and `message`.

#rid("MRK-52") The opening #strong[MUST] establish that `c` is the digest of a
configuration meeting #rref("MRK-29") and #rref("MRK-30") by one of the following
means. The method specification #strong[MUST] state which it uses.

- A checked configuration as in step 2 of #rref("MRK-50").
- For a Poseidon2 member, an #dfn[issuer-attested configuration]. The opening
  takes `c`, `created` and `method` as inputs. The method specification
  #strong[MUST] require the holder service to obtain `verified` true from Verify
  Proof before opening the credential. It #strong[MUST] state that the verifier
  trusts the issuer to sign only through a conforming issuing processor.

When a credential check needs the creation instant (#mreq("VCQ-CHK-7") or
#mreq("VCQ-CHK-8")), the computation #strong[MUST] read it from the authenticated
creation literal: under a checked configuration the literal that step 2 of
#rref("MRK-50") takes from `config`, and under an issuer-attested configuration the
input `created` that enters `meta`. It #strong[MUST] derive the key of that literal as
the key check of #rref("MRK-9") does and require any key supplied for it to equal the
derived key, refusing the credential otherwise. In Table 7 of #msec("sec-operations"),
`Order` assigns credential indices and `Derive` produces secured views. When the check
requires the creation instant, the method #strong[MUST] refuse the credential in `Order`
or `Derive` if the creation literal is absent or its key has a class other than `0x03`.
Such a credential lies outside the completeness premises of #mreq("VCQ-STM-2").

A #dfn[collision-resistant hash] makes it computationally infeasible to find
a collision. An #dfn[unforgeable signature] protects against producing a valid
signature for a new message without the private key. #dfn[Soundness] of the
method proof bounds the chance of accepting a false statement. Under these
assumptions, after the opening and the signature check, a holder of the private
key signed a message fixing `n`, the returned quads with their keys and `c`.
For Poseidon2 the message also fixes `created`, `method` and the public key
through `meta`. In hidden mode that conclusion also rests on the method's argument
that acceptance entails access to the signature (#mreq("VCQ-MTH-5")).

Verify Proof checks four facts for the holder. To the extent that the opening
takes them as given, the verifier relies on the issuer for them.

+ The quads are the canonical form of the document.
+ Each leaf carries the key assigned to each of its literals.
+ The terms bound by `meta` agree with the configuration and verifying key.
+ For an issuer-attested configuration the digested bytes have the form of
  #rref("MRK-30").

The key check of #rref("MRK-9") establishes the second fact for each key used
in a value comparison independently of that reliance.

#rid("MRK-32") The computation #strong[MUST] form the credential graph only
from the quads the openings return, applying steps 4 through 6 of Convert Payload
(#msec("sec-conversion")) and Definition 1 of #msec("sec-input"). After a whole-tree
opening it applies those steps to the complete set of quads. Where path and range
openings of the indexed member return part of the graph or none of it, steps 4 and 5 rest for the
whole graph on the issuer's processing under #rref("MRK-58") and steps 4 and 5 of
Transformation, and step 6 gives the issuer
with term identity `P(1, iota)` under #rref("MRK-53") and #rref("MRK-56").

#rid("MRK-33") For each term of an #dfn[opened quad], a quad an opening returns,
the computation #strong[MUST] derive every value it uses from the one term
encoding that entered the leaf. This applies to the kind, term hash, term identity,
comparison key, datatype identifier and language identifier.

#rid("MRK-34") In every opening the computation #strong[MUST] keep the following
first group of values as private inputs or private intermediate values.

- The tree salt, leaf salts, quad hashes, leaves, Merkle paths, all roots and `n` of
  the trees over the quads of the credential.
- The positions read by path or range openings, the run length and the indexed
  member's issuer digest (@sec-mrk-partial).
- The canonical proof configuration.
- Every term encoding and comparison key, except for a term stated in the result
  or a public input of the method.

The second group consists of the signed message and signature bytes, under
`lms-poseidon2-merkle-2026` with the leaf index and the path in the signature tree. Their
release follows the signature mode: #mreq("VCQ-MOD-1") keeps them with the holder in
hidden mode, and #mreq("VCQ-PRE-5") releases them in a revealed signature record in
revealed mode. The third group consists of the public key, under
`lms-poseidon2-merkle-2026` the key identifier and the root of the signature tree, `c` and
its halves, the creation time and the verification method. In hidden mode the method determines their
release within #mreq("VCQ-MOD-1"). In revealed mode #mreq("VCQ-PRE-5") releases the
verification method, #mreq("VCQ-PRE-6") releases the public key under #dfn[open issuers], the issuer policy
of #msec("sec-trust") in which the holder supplies the keys and the verifier checks their
authorization and applies its acceptance policy to each issuer (#mreq("VCQ-AUT-5")), and
#mreq("VCQ-PRE-7") keeps every further value of the issuer proof, such as the tree salt
and `created`, with the holder.

#rid("MRK-51") For each signature mode offered and each value in the second and
third groups, the method specification #strong[MUST] state whether the value
is private, is a public input, is bound to a public input through a digest
the verifier computes, or is a public value that the verifier service checks
separately from the method proof. For every public value it #strong[MUST] state where
the verifier obtains it.

#note[For example, in revealed mode the verifier service takes the public input
`message` from `signedMessage` in a revealed signature record. The signature bytes
of that record are a public value checked separately: the statement of
#msec("sec-statement") omits `signatureValue`, and the verifier service runs
Signature Verification on it and the message.]

#rid("MRK-35") The #dfn[content value] is `n` followed by the quad hashes in
increasing order. To establish distinct credentials under #mreq("VCQ-DAT-5"),
the method #strong[MUST] enforce one of two rules in its computation.

- Compare issuers and content values, or their digests, and refuse a repeated
  pair.
- Admit at most one credential per issuer.

The method specification #strong[MUST] restrict each presentation to one member
or define the comparison across members.

Within one member, equal canonical quads give equal content values under any
tree salts and proof configurations. Neither rule thus compares a value that two
issuances of one credential under one member can make different, and neither needs the
premise on the issuer of #mreq("VCQ-DAT-5").
Equal content values imply equal canonical quads or a hash collision.
Across members a different hash profile, key profile or timezone reading can
give the same quads different hashes.

#rid("MRK-36") When the method makes public a credential order, or a value that
depends on it, and derives that order from values defined here, the computation
#strong[MUST] derive it from values that depend on the tree salt, such as the
signed messages.

== Path and range openings <sec-mrk-partial>

The tree's #dfn[depth] `D` is the least non-negative integer with $2^D >= n$.
The Merkle path of position `i` consists of `D` digests
$h_0, ..., h_(D - 1)$. At level `k`, counting leaves as level zero, $h_k$ is
the digest of the sibling of the node on the route from leaf `i` to the root.

#note[For example, with `n = 3` the bottom row is `l_0, l_1, l_2, 0`.
The next row contains `a = P(MS26NODE, l_0, l_1)` and `b = P(MS26NODE, l_2, 0)`.
The root is `P(MS26NODE, a, b)`. Position 2 has path `(0, a)`.]

#rid("MRK-54") A path opening takes the tree (primary or index), `sigma`, `n`,
a position `i`, a quad with the components of each term encoding and a Merkle
path. For an IRI or blank node as subject, predicate or graph name, the pair of its
kind `kappa` and its inner digest `h = B(MS26TERM, enc'(t))` can stand for those
components. The pair gives the term identity `P(kappa, h)` and the term hash
`P(kappa, h, 0)` of #rref("MRK-20"). For the default-graph marker the opening
#strong[MUST] use the fixed value of #rref("MRK-20"). Before it reads or returns any
other value of a term given by a pair, such as an IRI string, the opening #strong[MUST]
take the term's encoding components and require that their inner digest equals `h`.
A computation that cannot supply them #strong[MUST] refuse a query that reads such a
value. The opening #strong[MUST] perform the following steps, accepting only when all
succeed. Its outputs are a #dfn[candidate root] and the quad, which the computation
uses only under #rref("MRK-56").

+ Require integers `0 <= i < n < 2^32` and a path of `D` digests.
+ Compute the quad hash `q` of #rref("MRK-21"). Set
  `v = P(MS26LEAF, q, P(MS26SALT, sigma, i))`.
+ For each `k` from 0 through `D - 1`, read bit `k` of `i`, starting at the
  least significant bit. If zero, set `v = P(MS26NODE, v, h_k)`. If one,
  set `v = P(MS26NODE, h_k, v)`.
+ Return `v` as the candidate root and return the quad.

A #dfn[selector] fixes leading components of the index key and can bound its
second component. The four forms are

- a predicate, fixing `id(p)`,
- a predicate and an interval, fixing `id(p)` and bounding `k(o)`,
- a predicate and object, fixing `id(p)`, `k(o)` and `id(o)`,
- a predicate, object and subject, fixing those three components and `id(s)`.

An #dfn[interval] $J$ has class $c$ equal to `0x01` or `0x08` and inclusive
integer endpoints $l_J$ and $u_J$. The lower bound constant $t_"min"$ and the upper bound
constant $t_"max"$, each where present, have class $c$.
Form the endpoints as follows, allowing an endpoint one integer beyond the class.

- For `>=` $t_"min"$ take $l_J = k(t_"min")$. For `>` $t_"min"$ take
  $l_J = k(t_"min") + 1$.
  With no lower bound take $l_J = c dot 2^240$.
- For `<=` $t_"max"$ take $u_J = k(t_"max")$. For `<` $t_"max"$ take
  $u_J = k(t_"max") - 1$.
  With no upper bound take $u_J = (c + 1) dot 2^240 - 1$.

Compare a quad to a selector by comparing the fixed components in order as
integers. At the first difference the quad is _below_ if its component is
smaller and _above_ if greater. When all agree, a selector with no interval
puts the quad _inside_. For an interval, first test $k(o) < l_J$ (_below_),
then $k(o) > u_J$ (_above_), and otherwise return _inside_. This order of tests
also places every quad when $l_J > u_J$, an empty interval.

Across classes the integer comparison orders keys by class. For a literal in
class $c$ with the fixed predicate, #rref("MRK-12") makes _inside_ equivalent
to satisfying the bounds on its value.

#rid("MRK-55") A range opening takes `sigma`, `n`, a selector, a start position
`a` and a length `l`. It #strong[MUST] require integers $1 <= n < 2^32$, `0 <= a`,
`0 <= l` and `a + l <= n` before it enumerates positions. The run comprises the
quads at positions `a` through `a + l - 1`.
For each position from `max(a - 1, 0)` through `min(a + l, n - 1)` inclusive,
the #dfn[positions read], it takes a quad and a Merkle path. The positions read are
the `l` positions of the run and up to two neighbours. A computation with a
fixed capacity #strong[MUST] verify the quad and path at every position read,
neighbours included, and treats as padding only the slots outside them. A method
specification that bounds the size of a range opening #strong[MUST] state whether the
bound counts the quads of the run or the positions read. A bound on the run
#strong[MUST] leave room for up to two further quads and paths for the neighbours. The opening #strong[MUST]
perform these steps, accepting only when all succeed. Its outputs are a candidate root
and the run, which the computation uses only under #rref("MRK-56"). A successful
opening with `l = 0` returns an empty run.

+ Perform a path opening in the index tree at every supplied position, using
  the given `sigma` and `n`. Require all paths to return the same root.
+ Require strictly increasing index keys in position order at all positions read.
+ Require every quad of the run to compare inside the selector.
+ If `a > 0`, require the quad at `a - 1` to compare below.
+ If `a + l < n`, require the quad at `a + l` to compare above.
+ Return the candidate root and the run alone. The neighbours serve only for the
  checks.

The computation #strong[MUST] require that each term identity and key of a selector,
those of a fixed predicate, object or subject and the key $k(t_"min")$ or $k(t_"max")$ of each
present bound constant, equals its derivation by #rref("MRK-20") or by Table 7 under the
extended key profile, with the timezone grammar of #cite("XMLSCHEMA11-2"), from the
corresponding constant of the triple pattern or filter that the selector stands for. It
#strong[MUST] then form the interval endpoints from those bound keys by the strict
adjustments and defaults above. For a selector fixing an object or specifying an interval, every literal key
`k(o)` read in steps 2 through 5 #strong[MUST] pass the key check of #rref("MRK-9"),
including the keys of both neighbours where present. The computation #strong[MUST]
refuse if it cannot check such a literal, and the method specification #strong[MUST]
list the literals it cannot check. For a predicate alone the steps use the key
in the term encoding covered by the quad hash. For a non-literal object use zero.

#note[
  For example, let the predicate identities at positions 0 through 4 be
  `3, 5, 5, 8, 8`. The objects at positions 1 and 2 are the integers 17 and 30.

  - For predicate 5, `a = 1` and `l = 2`. Positions 0 and 3 enclose the run.
  - For predicate 6, `a = 3` and `l = 0`. Position 2 is below and 3 above.
  - For predicate 9, `a = 5` and `l = 0`. The last quad is the only neighbour.
  - For predicate 5 with the class `0x01` interval `>= 18`, `a = 2` and `l = 1`.
    Position 1 is below by value and position 3 above by predicate.
  - Let the objects at positions 1 and 2 be 18 and 19 instead. For predicate 5 with
    the one-sided interval `> 18`, the bound key equals `k(18)`, $l_J = k(18) + 1$ and
    $u_J$ takes the class default. Then `a = 2` and `l = 1`: position 1 is below by
    value and position 3 above by predicate.
]

A #dfn[scan] matches one triple pattern against the quads of a credential and returns the
variable bindings of each match. A #dfn[reader] of a scan is an operation of the query, such
as a filter, that uses those bindings.

#rid("MRK-56") A computation that opens a credential by path or range openings,
including a single path opening, a single range opening, a range opening with an
empty run and a selection of no path, #strong[MUST] meet all the following conditions
before it uses a returned quad, a run or the issuer digest.

+ Use one `sigma` and one `n` throughout, and require $1 <= n < 2^32$ also when both
  roots are private inputs. Require all openings of each tree
  to return one root for that tree. Take the root of a tree with no opening
  as a private input.
+ Take the issuer digest as a private input and derive the issuer's term
  identity and term hash from it. Apply step 1 of #rref("MRK-50") and
  #rref("MRK-52"). Compute the signed message by #rref("MRK-53") using
  `sigma`, `n`, both roots, the issuer digest and the other inputs of
  #rref("MRK-50"). Apply the signature check of step 5 of #rref("MRK-50").
+ Use as returned quads the quads of individual path openings and the runs of
  range openings. Fix selector components only to the terms fixed in those
  positions by the triple pattern under evaluation. Use an interval only when every
  solution that contributes to the answer satisfies the bound on the matched object
  and no other use of the scan needs a mapping outside the interval. A filter that is
  the only reader of the scan, consists of one bound or a conjunction of a lower and an
  upper bound on the object, and is applied again to the rows taken from the run is a
  sufficient construction.

The method specification #strong[MUST] show that the returned quads, together with the
verified-issuer triples that Definition 1 of #msec("sec-input") derives from the
authenticated issuer digests, determine the answer (#mreq("VCQ-DAT-4")), that steps 4 through 6 of Convert Payload hold,
and that every required credential check holds over the whole credential graph
(#mreq("VCQ-CHK-2")). It #strong[MUST] state how it meets #rref("MRK-35"),
either reading every quad hash against `root_0` or admitting at most one
credential per issuer.

Under the assumptions of @sec-mrk-opening, a path whose root enters the verified
message establishes membership of its quad in that tree. In the primary tree this
places it among the `n` quads. For the index tree, the verifier also relies on
the issuer for the order, for equality of the two trees' quad sets and for
#rref("MRK-58"). Verify Proof checks these facts for the holder.

With these conditions the run contains every credential quad inside the selector. The
order puts all such quads together, and each end of the run reaches a tree boundary or
an adjacent quad strictly outside on that side. Every match of the triple pattern
agrees on the terms the selector fixes. Thus the computation can select all matching
credential quads from the run, or, with an interval, all those satisfying the bounds.
The verified-issuer triples of Definition 1 lie outside every run, since
#rref("MRK-58") keeps `vcq:verifiedIssuer` out of the credential quads. A method that
evaluates a pattern able to read them, in `vcq:verifiedIssuers` or under `GRAPH ?g`,
builds for each scan the part of Definition 1 that the pattern reads, taking the issuer
triples from the authenticated issuer digests.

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

The adversaries are those of #msec("sec-adversaries"). Table 8 gives each member one
column pair, classical (C) and quantum (Q), in two parts by hash profile. Its columns
abbreviate the members: E is `eddsa-sha256-merkle-2026`, ES is
`eddsa-sha256-merkle-salted-2026`, M is `mldsa44-sha256-merkle-2026`, PS is
`schnorr-poseidon2-merkle-2026`, PI is the provisional
`schnorr-poseidon2-merkle-pos-2026` and PL is `lms-poseidon2-merkle-2026`. A cell gives
the outcome and its premises. A premise is an assumption on a primitive, named by its
identifier in the premise glossary of #msec("sec-premises"), such as CR-SHA256, or by a
letter below where only this document uses it, such as DLB; a property of the method
proof, KCS; or reliance on the issuer, ISW. A cell that reads "Holds by" a requirement follows from that algorithm, as key
separation follows from the key selection of #rref("MRK-49"). The step from the premises
to the property is _assumed_ (#mreq("VCQ-MTH-6")) unless a premise cites a proof, and
Issue 3 lists each such step, each assumption on a primitive without a cited proof
and the reliance on the issuer, except the steps from KCS, which the proof method specification states with its own
assurance. The rows cover the cryptosuite, and a method proof adds the properties of its
proof system.

Table 8 cites the glossary premises CR-SHA256, CR-P2 for `P` as #rref("MRK-19") builds
it, MLD, RF-SHA256 and RF-P2. For hiding, a secret, uniform tree salt of 256 bits or one
field element meets the salt conditions of RF-SHA256 and RF-P2, and no bound on hiding is
cited. The glossary (#msec("sec-premises")) defines discrete logarithms and, in PRE-P2,
preimage resistance. #dfn[Second-preimage resistance] is the hardness of finding, for a given
input, a different input with the same output.

/ DLE: Unforgeability of Ed25519 under DL-Ed25519, with SHA-512 as a random oracle
  (#msec("sec-premises")). #cite("BRENDEL-ED25519") proves it for the Ed25519 variants that
  it analyses. That the acceptance rule of #rref("MRK-31") is one of them is _assumed_.
/ DLB: Unforgeability of the Schnorr signature of #rref("MRK-23") under DL-BJJ, with
  RF-P2 for its challenge and nonces as #rref("MRK-23") requires. That step is _assumed_:
  this document cites no proof for the combination.
/ HBP: Unforgeability of the signature of #rref("MRK-59") against both adversaries, for a
  signer that meets #rref("MRK-61"), from the preimage resistance (PRE-P2) and
  second-preimage resistance of `P` under distinct tweaks and from the joint pseudorandomness, against both adversaries,
  of the derivations of #rref("MRK-61") under the secret seed. #cite("RFC8554") and
  #cite("SP800-208") rest the structure on the hash functions that they fix. This
  document cites no proof for `P` with the tweak of @sec-mrk-hbs.
/ ISW: Reliance on the issuer of the indexed tree: its word for the order of the index tree, for the equality of its quads
  with those of the primary tree and for #rref("MRK-58") (@sec-mrk-partial).
/ KCS: Soundness of the method proof's system against the adversary of the column,
  together with the method's enforcement of the key check of #rref("MRK-9"). KS of that
  system establishes its soundness.

"Does not hold (Shor)" marks the quantum attack on DL-Ed25519 and DL-BJJ
(#msec("sec-premises")): Shor's algorithm #cite("SHOR") recovers a signing scalar for
either group, which suffices to sign. "Reduced margin" refers to the
generic quantum search that the glossary gives for the premise. For hiding, the generic attack on a
stored message is Grover's search #cite("GROVER") for the salt, at the quantum estimates
of RF-SHA256 and RF-P2. That estimate applies to a
uniform salt against which a recipient can test each guess independently, which takes
the message, the configuration digest, for a Poseidon2 member `meta`, and a guess of the
quads (@sec-mrk-sec-salt).

#[
#set text(size: 8.5pt)
#table(
  columns: (2.1fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr),
  inset: (x: 2.6pt, y: 3.6pt),
  table.header([*Property*], [*E C*], [*E Q*], [*ES C*], [*ES Q*], [*M C*], [*M Q*]),
  [Issuer authenticity: without the private key of an honestly generated pair, no party
    makes a verifying signature on a message that the key's holder has not signed],
    [Holds under DLE], [Does not hold (Shor)], [Holds under DLE], [Does not hold (Shor)],
    [Holds under MLD], [Holds under MLD],
  [Content binding: one signed message fixes `n`, the sequence of quads and the
    configuration digest],
    [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256],
    [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin],
  [Message separation: a signed message, recomputed by Hashing or an opening under another
    identifier with the same hash, gives the same digest only through a collision],
    [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256],
    [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin],
  [Key separation: Signature Verification accepts a key of the member's algorithm alone
    (#rref("MRK-49"))],
    [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")],
    [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")],
  [Hiding of the quads from a party that holds the signed message without the tree
    salt; equality of two messages stays visible],
    [Holds under RF-SHA256], [Holds under RF-SHA256; salt search about $2^128$], [Holds under RF-SHA256],
    [Holds under RF-SHA256; salt search about $2^128$], [Holds under RF-SHA256],
    [Holds under RF-SHA256; salt search about $2^128$],
  [Unlinkability of two presentations that release the signed message or the signature],
    [Does not hold: both recur (@sec-mrk-priv-correlation)], [Does not hold: an equality
    test links them], [Does not hold: both recur], [Does not hold: an equality test links
    them], [Does not hold: both recur], [Does not hold: an equality test links them],
  [Completeness of a range opening: the run is every quad that the selector places inside],
    [Not applicable: no range opening], [Not applicable], [Not applicable: no range
    opening], [Not applicable], [Not applicable: no range opening], [Not applicable],
  [Agreement of each key with its literal under the member's reading (#rref("MRK-10"),
    #rref("MRK-11")), for a credential that Verify Proof accepts],
    [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256],
    [Holds under CR-SHA256, reduced margin], [Holds under CR-SHA256], [Holds under CR-SHA256, reduced margin],
  [Agreement of a checked key with the strict derivation in #rref("MRK-9"), in a method
    proof. Whether a pair of checked keys decides a comparison is set by #rref("MRK-12")
    and #rref("MRK-13")],
    [Holds under KCS], [Holds under KCS against this adversary], [Holds under KCS],
    [Holds under KCS against this adversary], [Holds under KCS],
    [Holds under KCS against this adversary],
)
]

Table 8, part 1: security properties of the SHA-256 members against the two adversaries.

#[
#set text(size: 8.5pt)
#table(
  columns: (1.9fr, 1fr, 1fr, 1fr, 1fr, 1fr, 1fr),
  inset: (x: 2.6pt, y: 3.6pt),
  table.header([*Property*], [*PS C*], [*PS Q*], [*PI C*], [*PI Q*], [*PL C*], [*PL Q*]),
  [Issuer authenticity, as in part 1],
    [Holds under DLB], [Does not hold (Shor)], [Holds under DLB], [Does not hold (Shor)],
    [Holds under HBP], [Holds under HBP, reduced margin],
  [Content binding, as in part 1],
    [Holds under CR-P2, and CR-SHA256 for the configuration digest],
    [Holds under CR-P2 and CR-SHA256, reduced margin],
    [Holds under CR-P2, and CR-SHA256 for the configuration digest],
    [Holds under CR-P2 and CR-SHA256, reduced margin],
    [Holds under CR-P2, and CR-SHA256 for the configuration digest],
    [Holds under CR-P2 and CR-SHA256, reduced margin],
  [Message separation, as in part 1],
    [Holds under CR-P2], [Holds under CR-P2, reduced margin], [Holds under CR-P2],
    [Holds under CR-P2, reduced margin], [Holds under CR-P2], [Holds under CR-P2, reduced margin],
  [Key separation, as in part 1],
    [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")],
    [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")], [Holds by #rref("MRK-49")],
  [Hiding of the quads, as in part 1],
    [Holds under RF-P2], [Holds under RF-P2; salt search about $2^127$], [Holds under RF-P2],
    [Holds under RF-P2; salt search about $2^127$], [Holds under RF-P2],
    [Holds under RF-P2; salt search about $2^127$],
  [Unlinkability, as in part 1],
    [Does not hold: both recur], [Does not hold: an equality test links them],
    [Does not hold: both recur], [Does not hold: an equality test links them],
    [Does not hold: both recur, and the leaf index orders a key's reservations],
    [Does not hold: an equality test links them],
  [Completeness of a range opening, on the conditions of @sec-mrk-partial],
    [Not applicable: no range opening], [Not applicable],
    [Holds under CR-P2, DLB and ISW], [Does not hold as an issuer-attested property
    (Shor). For a correct tree, holds under CR-P2, reduced margin],
    [Not applicable: no range opening], [Not applicable],
  [Agreement of each key with its literal, as in part 1],
    [Holds under CR-P2], [Holds under CR-P2, reduced margin], [Holds under CR-P2],
    [Holds under CR-P2, reduced margin], [Holds under CR-P2], [Holds under CR-P2, reduced margin],
  [Agreement of a checked key with the strict derivation in #rref("MRK-9"), as in
    part 1],
    [Holds under KCS], [Holds under KCS against this adversary], [Holds under KCS],
    [Holds under KCS against this adversary], [Holds under KCS],
    [Holds under KCS against this adversary],
)
]

Table 8, part 2: security properties of the Poseidon2 members against the two adversaries.

#issue(3)[
  The assumptions on primitives in Table 8 are the glossary premises CR-SHA256, CR-P2,
  PRE-P2, DL-Ed25519, DL-BJJ, MLD, RF-SHA256 and RF-P2 (#msec("sec-premises")), whose
  basis that glossary states, and the following, which only this document uses and for
  which it cites no proof: SHA-512 as a random oracle, in DLE; and the
  second-preimage resistance of `P` under distinct tweaks with the joint pseudorandomness
  of the derivations of #rref("MRK-61"), against both adversaries, in HBP. A conditional proof
  retains these assumptions and closes only the step from them to the property. The
  _assumed_ steps of Table 8, which a proof or a published analysis can close, are: that the acceptance rule of #rref("MRK-31") is a
  variant that #cite("BRENDEL-ED25519") covers (DLE); the unforgeability of the
  Schnorr signature of #rref("MRK-23") from DL-BJJ, from RF-P2 for its challenge and
  from the nonce rule of #rref("MRK-23") (DLB); the unforgeability of
  the hash-based signature of #rref("MRK-59") with `P`, its tweak and the derivations of
  #rref("MRK-61") against both adversaries (HBP), and the separation of its uses of `P`
  from the other uses of `P` in this document; the hiding of a salted message under RF-SHA256
  and RF-P2; the arguments from collision resistance to content binding, message
  separation and key agreement, and from CR-P2, DLB and ISW to the completeness of a range
  opening, which @sec-mrk-opening and @sec-mrk-partial state without a published proof;
  and every margin against the quantum adversary beyond the generic attacks named. The
  completeness of a range opening also rests on ISW, reliance on the issuer of the
  indexed tree, which no proof closes: a proof of that step establishes completeness only
  for an issuer whose word ISW holds. The agreement of a checked key under KCS,
  for each adversary, is stated and closed by the assurance of the proof method that
  enforces #rref("MRK-9"), which its specification gives with its own issue. Key
  separation follows from #rref("MRK-49") and needs no further step.
]

== Separation of members and of hash inputs <sec-mrk-sec-domains>

Each SHA-256 member hashes its identifier into the signed message, and the salted profile
hashes it into every quad hash, leaf salt and leaf. The Poseidon2 profile begins each use
of `P` for a quad, salt, leaf, node or message with its own domain and hashes the suite
value into the signed message. A signed message that Hashing or an opening recomputes
under another identifier with the same hash therefore gives the same digest only through
a collision of that hash. Separately, #rref("MRK-49") tests that a key has the type of
the member's signature algorithm, which keeps apart members with different signature
algorithms. The hash-based signature separates the uses of `P` in its tree and its
signature check by the key identifier and domain byte of its tweak, and its private
derivations by their distinct inputs (@sec-mrk-hbs, #rref("MRK-61")). Below the signed message, members
of one hash profile share quad hashes, inner nodes or the primary tree by design.

== Tree salt <sec-mrk-sec-salt>

Given the message, tree salt, configuration digest and, for Poseidon2, `meta`,
a recipient can test a guessed set of quads by rebuilding the trees and comparing
messages. Two issuances under one member with the same salt, quads, configuration
and key yield equal messages. #rref("MRK-26") therefore calls for a uniform draw
for each credential. The seeded salts available in sparq for reproducible tests
fall outside that rule.

== Resource exhaustion <sec-mrk-sec-limits>

For some arrangements of blank nodes, Hash N-Degree Quads in RDFC-1.0 explores
many permutations. Tree construction reads every term and sorts the quads.
#rref("MRK-27") places the checks of the proof's members, of the length of the proof
bytes and of the key before canonicalization, and #rref("MRK-28") bounds the work of
conversion and canonicalization with limits that a conformance claim states.

== Maturity <sec-mrk-sec-maturity>

Ed25519, SHA-256, HMAC and ML-DSA-44 have published standards. This document
defines the Schnorr signature over Baby Jubjub, the stateful hash-based signature over
Poseidon2 and the byte hash `B` using Poseidon2. The Multikeys for Baby Jubjub and for
the hash-based signature use private-use codes. A hash-based key stays safe only while
its record under #rref("MRK-61") stays intact, which makes backup and replication of
such a key an operational hazard. The sparq
Schnorr signer has had a source review of operations that depend on the private
key. Its timing remains unmeasured.

= Privacy Considerations <sec-mrk-privacy>

This section is non-normative.

== What a verifier receives <sec-mrk-priv-receives>

In every mode the verifier receives the query result and the dataset commitment. A result
can itself state a term or a count computed by the query. In disclosed mode the verifier
also receives the credential and the issuer proof with the tree salt, or the
representation that the method defines under #mreq("VCQ-MOD-3"). In revealed mode it also
receives the records of #mreq("VCQ-PRE-5"), with the signed message, the signature bytes
and the verification method, and under open issuers the issuer IRI, public key and
controller that #mreq("VCQ-PRE-6") adds. In hidden mode it also receives the
method-specific public inputs that #rref("MRK-51") permits and the method declares.

== Values that confirm guesses <sec-mrk-priv-holder>

For a given member, a quad hash depends on the quad alone. In the original
SHA-256 profile the root also depends only on the content. A recipient could
compare either with a guess, so #rref("MRK-34") keeps both private.
A configuration digest that a method releases recurs across presentations and
can confirm a guess at the verification method and creation time.

== Comparison keys <sec-mrk-priv-keys>

A key of class `0x01` to `0x05` or `0x08` determines the value that Table 7 reads from
its literal, up to the distinctions that a comparison ignores, such as the sign of zero. A
key of class `0x06` holds the whole lexical form. One of class `0x07` holds up to the
first 30 UTF-8 bytes, padded on the right with zeros, which can leave the original length
ambiguous: a string of one U+0000 and a string of two give the same payload.
#rref("MRK-34") keeps a key private with its term. A literal that the result or a public
input states permits the derivation of its key, and a method specifies any key that it
transmits.

== Correlation <sec-mrk-priv-correlation>

Revealed-mode presentations that reuse one issuer proof expose the same signed
message and signature bytes. Verifiers can link those presentations to one
another, even across services. A verifier sharing these values with the issuer
can also link a presentation to issuance (#msec("sec-priv-correlation")).
Re-signing with a different tree salt yields a different message unless the
hash collides. A signature under `lms-poseidon2-merkle-2026` also carries its leaf index
`q`. Seeing `q` shows that every lower leaf index of that key is closed to new
reservations. Comparing the leaf indices of signatures under the same key orders their
reservations. The index shows neither how many signatures were completed, since a skipped or
abandoned leaf stays unused, nor the order in which they were completed. In hidden mode
the signature, and with it `q`, stays with the holder.

== Parts of a credential <sec-mrk-priv-parts>

Tree depth and the number of positions read by path and range openings depend
on the credential. A method whose public sizes reflect these quantities
declares that disclosure under #mreq("VCQ-MTH-5").

#counter(heading).update(0)
#set heading(
  numbering: (..ns) => if ns.pos().len() > 1 { numbering("A.1", ..ns) },
  supplement: h => if h.depth == 1 { h.body } else { [Section] },
)

= Appendix A: Test vectors <sec-mrk-vectors>

This section is non-normative.

These component vectors illustrate steps of Hashing, and @sec-mrk-vec-index lists
them. Digests are hexadecimal. Consecutive lines
of a signature form one byte string. Both Ed25519 signatures use the key from
TEST 1 in section 7.1 of #cite("RFC8032"), with public key

```
d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a
```

Its Multikey encoding by Table 3 is the following string. Under the base58-btc multibase
encoding of @sec-mrk-vm the bytes `00 00 01` give `z112`.

```
z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw
```

== Original SHA-256 profile <sec-mrk-vec-sha>

For `eddsa-sha256-merkle-2026` the first quad below has the indicated quad
hash. Including the second quad gives the root shown.

#text(size: 9pt)[
```
_:c14n0 <http://ex/balance> "1250.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:vc:1> <http://ex/name> "Alice"@en .
```
]

```
Quad hash
8c4a491021d82e07c77c748df8c123d9721163cb8da614c7d21a4aef901c1146
Root
311072a0f565868c243e392ea085e4c2fe752b39751e0707bcd7e42c78683682
```

Use a tree salt of 32 bytes of `0x07`, `n = 2` and 32 bytes of `0x09` in
place of the configuration digest.

```
Signed message
d79eb8afe1cbb6c7c146089a2522aa54a6a875176585d135a39d129d50be81a8
Ed25519 signature
82f02d82b9845d064bae00df4668950cc03007af33ca6e9970ea0f5514b62eca
4af505ea8ada76d779bcfc7fa06dcafd997be37abedb75ff6a5ea2ef0bf33501
```

The proof bytes are this signature followed by the tree salt. Their `proofValue` is the
following string, written on two lines that form one string.

```
zn75wbUCpUDjHW9DZ7oNVpDhnFvsfTYbGnoHDKa5DinfiAjT3J9GcGWcDfuCFP2YwZ
vtMeAxpKsF4MVU2wuxq82uq9j9eghmmBKsx4QjRzW42BXRxQhQ7wECxyWy3BUSBgza
```

== Salted SHA-256 profile <sec-mrk-vec-salted>

For `eddsa-sha256-merkle-salted-2026` take these three quads in quad-hash
order and a tree salt of 32 bytes of `0x07`.

#text(size: 9pt)[
```
<urn:s> <urn:p> "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> .
<urn:s> <urn:p> "café"@fr .
<urn:s> <urn:p> "+0255"^^<http://www.w3.org/2001/XMLSchema#unsignedByte> <urn:g> .
```
]

```
Quad hashes
134823ee4a3e5be57e9e691bb473c26e3acb3e8010e1e1ef70e0bbae74f203e4
5bc85d70b5b815b7dccd37680ffb5aea52d752ab2136147f53f95d77d529b57f
d6f4489e0f3e5567fd518d19af26266090afeb03805c66ae3d0f4030de02bf91

Leaf salt at position 0
6e131a1aa2cc94415b81ff499a4f5c1009aee64b931f95739333943ae5d9efda

Leaves before padding
a6d469f15e349d40c6d2356e4794ecf10857fee03835bcd9aa8e9fee7189fba7
415a80b73c3851ac7e798f07120b1130bce018c8d1dfc9be2b244882f7236aac
0fe3809b47e290217e53b3df5771d49b20efbc87cc5f418a7f8bb8d578e47aa2

Root
fc4a4ce8668698ac3b558df26d761d77fbf270ae1b510a0dd111d60c33324fbe
```

For this hash input only, use the UTF-8 bytes of the following line including
the final line feed. A configuration under #rref("MRK-30") has three or four
additional quads, a common blank node subject and the datatype
`sec:cryptosuiteString` on the identifier.

#text(size: 9pt)[
```
<urn:p> <https://w3id.org/security#cryptosuite> "eddsa-sha256-merkle-salted-2026" .
```
]

```
SHA-256 of the line
e288615f086849a7af1ccf66fa6c282e66d6fa5230d34713ad98505e7a21cd19
Signed message
7ada8086e99b1c2fabeffd699576cde588612b558f875b6eb707965f1f31e326
Ed25519 signature
e9306fc81e70d844b766670b7b213ced2ee477eea991a04f45bcc704b47d28fc
191f5756e91f0db8f9d1b3030136d3d2dc7abf9208cee6ae2086802a6f8da600
```

== Poseidon2 profile <sec-mrk-vec-poseidon>

For `schnorr-poseidon2-merkle-2026`, applying `pi` to `(0, 0, 0, 0)`
gives the following state in order.

```
0x18dfb8dc9b82229cff974efefc8df78b1ce96d9d844236b496785c698bc6732e
0x095c230d1d37a246e8d2d5a63b165fe0fade040d442f61e25f0590e5fb76f839
0x0bb9545846e1afa4fa3c97414a60a20fc4949f537a68cceca34c5ce71e28aa59
0x18a4f34c9c6f99335ff7638b82aeed9018026618358873c982bbdde265b2ed6d
```

Use the decimal quad of @sec-mrk-vec-sha alone, `sigma = 7`, `n = 1`,
32 bytes of `0x09` for the configuration digest and `meta = 0`.

```
Suite value
0x28bc522d9aa85e85e67d0a3b45124f91251266934bd325a9aa440043e74f16ff
Term hash of the default graph
0x14acf45f4341c42ed4a746a67fefb355e7f484690e941d3d778167a9457090aa
Quad hash
0x18b29490f68c4af6b3b2d96e0824344927f4f541e6dec5bb2802f3e288c5c1a2
Root
0x0a6bb130a5e4691b0f13a1abe83604e81f62a55e3c0f91ef15c859dee31c83ff
Signed message
0x11d3772b6e07a2d71fb63ccef479fc94c43e6c8837cf7e387737043504aed322
```

== Comparison keys <sec-mrk-vec-keys>

#table(
  columns: (2.5fr, 1fr, 1fr),
  table.header([*Literal*], [*Base*], [*Extended*]),
  [`"1970-01-01"^^xsd:date`], [`0x00`], [`0x08`],
  [`"1970-01-01Z"^^xsd:date`], [`0x00`], [`0x7F`],
  [`"255"^^xsd:unsignedByte`], [`0x00`], [`0x01`],
  [`"256"^^xsd:unsignedByte`], [`0x00`], [`0x00`],
)
Table 9: the class byte of four literals.

Every key in the base column is all zero. In the extended column the payload of
`"1970-01-01"` begins with `80 00 00 00 00 00 00 00`, the payload of `"255"` is
$255 dot 10^18 + 2^239$ as 30 bytes, and the other two payloads are zero.

Under the legacy timezone reading of #rref("MRK-11"),
`"2000-02-29T00:00:00Z05:30"^^xsd:dateTime` has class `0x03`. Its payload
begins with `80 00 00 dd 99 78 c0 40` in hexadecimal. Under the timezone grammar of
#cite("XMLSCHEMA11-2"), which the other members and the key check of #rref("MRK-9")
use, among them `lms-poseidon2-merkle-2026` in the computation of every leaf, its lexical
form is invalid and its key is all zero with class `0x00`, so the key check of a leaf
that carries the legacy key fails. The literal
`"2001-02-29T00:00:00Z05:30"^^xsd:dateTime` has class `0x00` under both readings,
since its calendar date is invalid.

The literal `"1970-01-01Z05:30"^^xsd:date` has the valid temporary string
`1970-01-01+05:30`, a date with a timezone. `schnorr-poseidon2-merkle-2026` gives it class
`0x7F` under the legacy reading. `eddsa-sha256-merkle-2026` and `mldsa44-sha256-merkle-2026`
give it the all-zero key, since their base key profile assigns that key to every
`xsd:date` before Table 7. `eddsa-sha256-merkle-salted-2026`, `lms-poseidon2-merkle-2026` and
`schnorr-poseidon2-merkle-pos-2026` give it class `0x00`, since its lexical form is invalid
under the timezone grammar of #cite("XMLSCHEMA11-2"). Both legacy members keep the lexical
form `1970-01-01Z05:30` in the term encoding.

== Vector index <sec-mrk-vec-index>

#table(
  columns: (0.4fr, 1.5fr, 2.6fr),
  table.header([*Id*], [*Operation*], [*What it fixes*]),
  [A.1], [Hashing, Proof Serialization (#rref("MRK-48")) and the final step of Create
    Proof (#rref("MRK-43")), `eddsa-sha256-merkle-2026`], [Quad hash, root, signed message,
    Ed25519 signature and `proofValue` for two quads.],
  [A.2], [Hashing and Proof Serialization (#rref("MRK-48")),
    `eddsa-sha256-merkle-salted-2026`], [Quad hashes, leaf salt, leaves,
    root, signed message and Ed25519 signature for three quads.],
  [A.3], [Permutation `pi` and Hashing, `schnorr-poseidon2-merkle-2026`], [`pi` on the
    zero state; suite value, default-graph term hash, quad hash, root and signed message
    for one quad.],
  [A.4], [Comparison keys (#rref("MRK-10"), #rref("MRK-11"))], [The class bytes of Table 9
    and the keys of literals under the legacy timezone reading.],
)
Table 10: the vectors of this appendix.

The implementation report #cite("ZKSPARQL-IMPL") lists the test files of the sparq
repository that fix these vectors and the test-vector plan for complete credentials.

= Appendix B: Implementation status <sec-mrk-status>

This section is non-normative. Table 11 lists, for each member, the vectors of
Appendix A and the numbered cases of the test-vector plan in #cite("ZKSPARQL-IMPL") that
apply to it.

#table(
  columns: (2.3fr, 1fr, 1.4fr),
  table.header([*Member*], [*Vectors*], [*Planned cases*]),
  [`eddsa-sha256-merkle-2026`], [A.1, A.4], [1 to 4, 6],
  [`eddsa-sha256-merkle-salted-2026`], [A.2, A.4], [1 to 4, 6],
  [`schnorr-poseidon2-merkle-2026`], [A.3, A.4], [1 to 4, 6],
  [`mldsa44-sha256-merkle-2026`], [A.4], [1 to 3, 6],
  [`lms-poseidon2-merkle-2026`], [A.4], [1 to 3, 6, 7],
  [`schnorr-poseidon2-merkle-pos-2026`], [A.4], [1 to 6],
)
Table 11: vectors and planned cases by member.

The status of each member in the sparq repository, and the identifiers that the repository
implements outside this registry, are in the
#link("../zksparql-implementation-report/#impl-mrk-status")[status section for this
document] of #cite("ZKSPARQL-IMPL").

= Appendix C: Requirement index <sec-mrk-req-index>

The classes are those of @sec-mrk-conformance: conforming proof (D), issuing processor
(I), verifying processor (V), conforming opening (O), proof method specification (M) and
member specification (S). Where a requirement has parts for several roles, D is bound by the form of a
value, I by its construction, V and O by the checks for their roles, and M by
what a method specification states. An opening taking a value as an input under
#rref("MRK-50"), #rref("MRK-52") or #rref("MRK-56") meets the requirement defining
that value through the checks in those requirements. A path or range opening meets
#rref("MRK-21") and #rref("MRK-53") by applying their formulas for the quad hash, leaf
salt, leaf and inner node at the positions that it reads (#rref("MRK-54"),
#rref("MRK-55")). #rref("MRK-29") and #rref("MRK-30")
apply to an opening using a checked configuration.

The retired identifiers are `MRK-6`, `MRK-24`, `MRK-25`, `MRK-37` and `MRK-38`.

#block(breakable: false)[
#set text(size: 9pt)
#table(
  columns: (1fr, 1.35fr, 1.1fr, 1fr, 1.35fr, 1.1fr), inset: 3pt,
  table.header([*Id*], [*Section*], [*Classes*], [*Id*], [*Section*], [*Classes*]),
  [#rref("MRK-1")], [@sec-mrk-conformance], [All],
  [#rref("MRK-31")], [@sec-mrk-verification], [V, O],
  [#rref("MRK-2")], [@sec-mrk-members], [I, V],
  [#rref("MRK-32")], [@sec-mrk-opening], [O],
  [#rref("MRK-3")], [@sec-mrk-vm], [I, V, O],
  [#rref("MRK-33")], [@sec-mrk-opening], [O],
  [#rref("MRK-4")], [@sec-mrk-proof], [D, V],
  [#rref("MRK-34")], [@sec-mrk-opening], [O],
  [#rref("MRK-5")], [@sec-mrk-proof], [D, V],
  [#rref("MRK-35")], [@sec-mrk-opening], [O, M],
  [#rref("MRK-7")], [@sec-mrk-term], [I, V, O],
  [#rref("MRK-36")], [@sec-mrk-opening], [O],
  [#rref("MRK-8")], [@sec-mrk-term], [I, V],
  [#rref("MRK-39")], [@sec-mrk-proof], [D, I, V],
  [#rref("MRK-9")], [@sec-mrk-key-use], [O, M],
  [#rref("MRK-40")], [@sec-mrk-schnorr], [D, I, V, O],
  [#rref("MRK-10")], [@sec-mrk-key-classes], [I, V, O],
  [#rref("MRK-41")], [@sec-mrk-algorithms], [I, V],
  [#rref("MRK-11")], [@sec-mrk-key-classes], [I, V, O],
  [#rref("MRK-42")], [@sec-mrk-instantiate], [I, V],
  [#rref("MRK-12")], [@sec-mrk-key-use], [O],
  [#rref("MRK-43")], [@sec-mrk-create], [I],
  [#rref("MRK-13")], [@sec-mrk-key-use], [O, M],
  [#rref("MRK-44")], [@sec-mrk-verify], [V],
  [#rref("MRK-14")], [@sec-mrk-key-use], [O],
  [#rref("MRK-45")], [@sec-mrk-transformation], [I, V],
  [#rref("MRK-15")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-46")], [@sec-mrk-hashing], [I, V],
  [#rref("MRK-16")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-47")], [@sec-mrk-config], [I, V],
  [#rref("MRK-17")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-48")], [@sec-mrk-serialization], [I],
  [#rref("MRK-18")], [@sec-mrk-sha], [I, V, O],
  [#rref("MRK-49")], [@sec-mrk-verification], [V],
  [#rref("MRK-19")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-50")], [@sec-mrk-opening], [O],
  [#rref("MRK-20")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-51")], [@sec-mrk-opening], [M],
  [#rref("MRK-21")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-52")], [@sec-mrk-opening], [O, M],
  [#rref("MRK-22")], [@sec-mrk-poseidon], [I, V, O],
  [#rref("MRK-53")], [@sec-mrk-index], [I, V, O],
  [#rref("MRK-23")], [@sec-mrk-schnorr], [I, V, O],
  [#rref("MRK-54")], [@sec-mrk-partial], [O],
  [#rref("MRK-26")], [@sec-mrk-create], [I],
  [#rref("MRK-55")], [@sec-mrk-partial], [O, M],
  [#rref("MRK-27")], [@sec-mrk-verify], [V],
  [#rref("MRK-56")], [@sec-mrk-partial], [O, M],
  [#rref("MRK-28")], [@sec-mrk-transformation], [I, V],
  [#rref("MRK-57")], [@sec-mrk-members], [S],
  [#rref("MRK-29")], [@sec-mrk-config], [I, V, O],
  [#rref("MRK-58")], [@sec-mrk-index], [I, V],
  [#rref("MRK-30")], [@sec-mrk-config], [I, V, O],
  [#rref("MRK-59")], [@sec-mrk-hbs], [V, O],
  [], [], [],
  [#rref("MRK-60")], [@sec-mrk-hbs], [D, I, V, O],
  [], [], [],
  [#rref("MRK-61")], [@sec-mrk-hbs], [I],
)
Table 12: the requirements and the classes that each binds.
]

= Appendix D: Revision history <sec-mrk-revisions>

This section is non-normative.

*14 December 2026.* The draft of 10 October 2026 was rewritten in the form
of the W3C Data Integrity cryptosuite specifications. This revision introduced
the provisional indexed member as `schnorr-poseidon2-merkle-indexed-2026`,
the closed set of proof members with purpose `assertionMethod`, credential
identity by content value, and the table of security properties against
classical and quantum adversaries.

*14 December 2026, later.* The indexed member took the identifier
`schnorr-poseidon2-merkle-pos-2026` of the change under review. Its index
key places the object's comparison key before the object's identity. The two
trees now derive leaf salts alike, and the signed message covers the issuer
digest. This revision added #rref("MRK-58") and selectors with an interval
of one key class for range openings.

*15 December 2026.* This revision registered `lms-poseidon2-merkle-2026` (at risk), with
the stateful hash-based signature of @sec-mrk-hbs, #rref("MRK-59") to #rref("MRK-61"), a
column pair of Table 8 and the premise HBP. Its record of used leaves changes by one atomic
reservation, and its private derivations take distinct inputs per purpose and position.

*16 December 2026.* The test files, the test-vector plan, the implementation status and
the repository commits that it names moved to #cite("ZKSPARQL-IMPL"). Table 11 indexes
the vectors and planned cases by member. Table 8 and Issue 3 cite the premise glossary of the main
specification. Issue 4 announces the encodings and signature-algorithms modules.

#set heading(numbering: none, supplement: auto)

= References <sec-mrk-refs>

== Normative references <sec-mrk-refs-normative>


#references((
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("IEEE754", [IEEE. #emph[IEEE Standard for Floating-Point Arithmetic]. IEEE 754-2019.]),
  ("JSON-LD11-API", [Kellogg, G.; Longley, D.; Champin, P.-A. (eds). #emph[JSON-LD 1.1
    Processing Algorithms and API]. W3C Recommendation, 16 July 2020.
    https://www.w3.org/TR/2020/REC-json-ld11-api-20200716/.]),
  ("MULTICODEC", [Multiformats. #emph[The multicodec table], commit
    `f1592100a4d1f93606b67c95bf69a222196349d7`, the table as of 13 December 2026.
    #link("https://github.com/multiformats/multicodec/blob/f1592100a4d1f93606b67c95bf69a222196349d7/table.csv").]),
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
    (EdDSA)]. RFC 8032, IRTF, January 2017. https://www.rfc-editor.org/rfc/rfc8032.]),
  ("RFC8174", [Leiba, B. #emph[Ambiguity of Uppercase vs Lowercase in RFC 2119 Key Words].
    RFC 8174, IETF, May 2017. https://www.rfc-editor.org/rfc/rfc8174.]),
  ("RFC8785", [Rundgren, A.; Jordan, B.; Erdtman, S. #emph[JSON Canonicalization Scheme
    (JCS)]. RFC 8785, Independent Submission, June 2020. https://www.rfc-editor.org/rfc/rfc8785.]),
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
  ("XML11", [Bray, T.; Paoli, J.; Sperberg-McQueen, C. M.; Maler, E.; Yergeau, F.;
    Cowan, J. (eds). #emph[Extensible Markup Language (XML) 1.1 (Second Edition)]. W3C
    Recommendation, 16 August 2006. https://www.w3.org/TR/2006/REC-xml11-20060816/.]),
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
  ("BABYJUBJUB", [WhiteHat, B.; Bellés, M.; Baylina, J. #emph[Baby Jubjub Elliptic Curve].
    ERC-2494, 2020. https://eips.ethereum.org/EIPS/eip-2494.]),
  ("BRENDEL-ED25519", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable
    Security of Ed25519: Theory and Practice]. IEEE Symposium on Security and
    Privacy, 2021. https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1].
    W3C Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
  ("RFC6962", [Laurie, B.; Langley, A.; Kasper, E. #emph[Certificate Transparency]. RFC
    6962, IETF, June 2013. https://www.rfc-editor.org/rfc/rfc6962.]),
  ("RFC8554", [McGrew, D.; Curcio, M.; Fluhrer, S. #emph[Leighton-Micali Hash-Based
    Signatures]. RFC 8554, IRTF, April 2019. https://www.rfc-editor.org/rfc/rfc8554.]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("SP800-208", [Cooper, D. A.; Apon, D. C.; Dang, Q. H.; Davidson, M. S.; Dworkin, M. J.;
    Miller, C. A. #emph[Recommendation for Stateful Hash-Based Signature Schemes]. NIST
    Special Publication 800-208, October 2020. https://doi.org/10.6028/NIST.SP.800-208.]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 16 December 2026. Published on this
    site as `zksparql-implementation-report`,
    #link("../zksparql-implementation-report/").]),
))
