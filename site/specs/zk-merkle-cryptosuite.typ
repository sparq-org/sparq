// Merkle-root cryptosuites for RDF verifiable credentials. Normative computations
// mirror crates/sparq-merkle-suite and zk/noir-query/core. The frozen SHA vectors
// also remain asserted by zk/sparql-evaluator/model/tests/merkle_suite.rs.

#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite

#set document(title: "Merkle-Root Cryptosuites for RDF Verifiable Credentials")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show table: set par(justify: false)
#set table(align: left)

#spec-head()

#intro-section("abstract", "Abstract")[
  This document defines Data Integrity cryptosuites for RDF verifiable credentials
  in which the issuer signs a salted message committing to a Merkle root over the
  credential's quads. The Poseidon2 member and the SHA-256 successor also
  salt each quad leaf. A literal's encoding carries a comparison key for the value
  types supported by its suite, including numbers, dates, date-times, booleans and
  `xsd:string` prefixes. A zero-knowledge proof can then authenticate a credential
  without canonicalizing it and reuse a checked key for typed comparisons.
  The suite family defines `eddsa-sha256-merkle-2026` for hash-accelerated zkVMs,
  its salted-leaf successor `eddsa-sha256-merkle-salted-2026`,
  `schnorr-poseidon2-merkle-2026` for arithmetic circuits, its indexed revision
  `schnorr-poseidon2-merkle-pos-2026`, which additionally signs a tree over the
  same quads sorted by an index key so that a proof can open a contiguous run of
  leaves instead of recomputing every quad, and the post-quantum
  `mldsa44-sha256-merkle-2026`.
]

#sotd()

= Introduction

The `eddsa-rdfc-2022` cryptosuite #cite("VC-DI-EDDSA") signs hashes of the
RDFC-1.0 canonical form #cite("RDF-CANON") of a credential. A proof of a SPARQL
answer #cite("SPARQL11-QUERY") over such a credential must either repeat the
canonicalization inside the proof or trust a canonical form supplied by the
holder. It must also parse every literal it compares.

The suites in this document move canonicalization to the issuer. The issuer
signs a Merkle tree over the canonical quads, so a proof only hashes the quads
it is given and checks they form the signed tree. Each literal leaf carries a
fixed-width comparison key, derived from the lexical form, that compares in value
order as bytes or as a field element.

The suites are designed for the two signature modes of the ZK SPARQL answers
specification #cite("ZKSPARQL-ANSWERS"). In `hidden` mode the proof verifies the
signature. In `revealed` mode the holder presents the signature and the proof
outputs the signed message. Because the message is salted, it does not let a
verifier test guesses about the credential's content.

== Conformance

The key words MUST, MUST NOT, SHOULD and MAY are to be interpreted as described
in RFC 2119 #cite("RFC2119") when, and only when, they appear in capitals.

== Suite family

#table(
  columns: (auto, auto, auto, 1fr),
  [*Identifier*], [*Tree hash*], [*Signature*], [*Implementation status*],
  [`eddsa-sha256-merkle-2026`], [SHA-256], [Ed25519 #cite("RFC8032")],
    [Native issuance and verification in `sparq-merkle-suite` and a frozen zkVM relation],
  [`eddsa-sha256-merkle-salted-2026`], [SHA-256], [Ed25519 #cite("RFC8032")],
    [Opt-in native issuance and verification in `sparq-merkle-suite`],
  [`schnorr-poseidon2-merkle-2026`], [Poseidon2 over BN254], [Schnorr over Baby Jubjub],
    [Native issuance and verification, Noir credential opening and the authenticated Noir query method],
  [`schnorr-poseidon2-merkle-pos-2026`], [Poseidon2 over BN254], [Schnorr over Baby Jubjub],
    [Native issuance and verification, and path or sorted-range opening in the Noir query method],
  [`mldsa44-sha256-merkle-2026`], [SHA-256], [ML-DSA-44 #cite("FIPS204")],
    [Specified here; not yet implemented],
)

The implementations are research grade and externally unaudited. The Node successful-result
method uses its own credential format. Its bundled date and unsigned integer filters belong
to that method.

= Data model

A credential secured with one of these suites carries a `DataIntegrityProof`
#cite("VC-DATA-INTEGRITY") with:

- `cryptosuite`: one identifier from the table above;
- `verificationMethod`: the issuer's key;
- `proofPurpose`: `assertionMethod`;
- optionally `created`;
- `proofValue`: the base58-btc multibase encoding (prefix `z`) of the signature
  bytes followed by the 32-byte tree salt.

A hidden- or revealed-mode answer presentation MUST keep the issuance salt private.
Whole-credential verification uses the salt carried by the credential. For the Poseidon2
member it is the canonical, unsigned
32-byte big-endian encoding of a uniformly sampled field element; encodings at
or above the field modulus MUST be rejected. The SHA-256 members use uniformly
sampled byte salts.

= Encoding

== Canonical quads

The issuer canonicalizes the unsecured credential with RDFC-1.0 using SHA-256.
The result is a set of quads with canonical blank node labels. Blank nodes keep
those labels in their leaves. The RDFC-1.0 profile excludes RDF 1.2 triple terms
and directional language-tagged literals.

== Term encoding

All lengths are 32-bit unsigned big-endian integers, and strings are UTF-8.
The SHA-256 successor rejects components whose byte length exceeds that range.
The #dfn[term encoding] `enc(t)` of a term `t` is:

- an IRI: byte `0x01`, then the length and bytes of the IRI;
- a blank node: byte `0x02`, then the length and bytes of its label without `_:`;
- a literal: byte `0x03`, then the length and bytes of the lexical form, of the
  datatype IRI, and of the language tag in lower case (empty when there is
  none), then the 31-byte comparison key;
- the default graph, as a graph name: byte `0x00`.

== Comparison keys

A literal's #dfn[comparison key] is one class byte and 30 payload bytes,
computed from its datatype and lexical form only. It is an order-preserving
encoding of the literal's value. For two literals whose keys have the same class
from `0x01` to `0x06`, comparing the keys as unsigned big-endian integers gives
the result of the SPARQL operators `=`, `!=`, `<`, `>`, `<=` and `>=` on the
literals #cite("SPARQL11-QUERY"). Class `0x08` compares calendar days for methods
that support timezone-free `xsd:date` value comparisons as a SPARQL extension.

- Keys of different classes MUST NOT be compared.
- A class `0x07` key decides an order only when the two prefixes differ.
- Keys of class `0x00` or `0x7F` decide nothing.
- Equal keys do not make two literals the same RDF term. `sameTerm`, joins and
  `DISTINCT` use RDF term identity, including lexical form, datatype and language tag.
- A function such as `STRSTARTS` that has its own argument compatibility rules
  MUST apply them before it uses a key.

In every other case, a proof uses the lexical form.

The SHA-256 successor and the Poseidon2 member use the checked date and derived-integer
entries below. The original SHA-256 tree profile gives every `xsd:date` and every
built-in integer subtype other than `xsd:integer` the all-zero key. Base
`xsd:integer`, `xsd:decimal` and valid `xsd:dateTime` values share the same classes
across editions. The SHA-256 successor accepts a standalone `Z` or a signed
`HH:MM` timezone offset for both `xsd:date` and `xsd:dateTime`.
Poseidon2 retains its original timezone encoding.
Each example gives the first byte of the key.

#table(
  columns: (2fr, 1fr, 1fr),
  table.header[Typed literal][Original SHA-256][SHA-256 successor and Poseidon2],
  [`"1970-01-01"^^xsd:date`], [`0x00`], [`0x08`],
  [`"1970-01-01Z"^^xsd:date`], [`0x00`], [`0x7F`],
  [`"255"^^xsd:unsignedByte`], [`0x00`], [`0x01`],
  [`"256"^^xsd:unsignedByte`], [`0x00`], [`0x00`],
)

#table(
  columns: (auto, 1fr, 1.6fr),
  [*Class*], [*Literals*], [*Payload*],
  [`0x01`], [valid `xsd:integer`, its built-in derived datatypes, and `xsd:decimal`],
    [the value times 10#super[18] plus 2#super[239], as 30 bytes; integers and
     decimals with equal values share a key],
  [`0x02`], [valid `xsd:double` and `xsd:float`],
    [8 bytes: the IEEE 754 binary64 value's bits, with every bit inverted when the
     sign bit is set and only the sign bit inverted otherwise. A float is widened
     to binary64 first, and negative zero is encoded as zero.],
  [`0x03`], [`xsd:dateTime` with a timezone],
    [8 bytes: milliseconds since 1970-01-01T00:00:00Z plus 2#super[63]],
  [`0x04`], [`xsd:dateTime` without a timezone], [as class `0x03`, read as UTC],
  [`0x05`], [`xsd:boolean`], [one byte: 0 for `false` or `0`, 1 for `true` or `1`],
  [`0x06`], [`xsd:string` of at most 30 bytes and no U+0000],
    [the lexical bytes],
  [`0x07`], [other `xsd:string`], [the first 30 lexical bytes],
  [`0x08`], [timezone-free `xsd:date` with years from `0001` through `9999`],
    [8 bytes: proleptic Gregorian days since 1970-01-01 plus 2#super[63]],
  [`0x7F`], [valid values the key cannot represent],
    [none: decimals with more than 18 fractional digits or a magnitude of at least
     2#super[239]/10#super[18]; NaN; date-times whose year is not four digits from
     0001, that end at 24:00:00, or that have sub-millisecond precision; dates with a timezone or a year outside the date-time profile],
  [`0x00`], [every other literal, including `rdf:langString` and ill-typed
    literals], [none],
)

Payload bytes not listed are zero. For class `0x06`, byte order is code point
order because UTF-8 preserves it. Language-tagged strings get no key because
SPARQL defines no order on them. The validity of a date or date-time, including 29 February,
follows the proleptic Gregorian calendar of its actual year, however many
digits it has.

== Leaves and tree

For `eddsa-sha256-merkle-2026` and `mldsa44-sha256-merkle-2026`:

+ The leaf of a quad `(s, p, o, g)` is
  `SHA-256(0x00 || enc(s) || enc(p) || enc(o) || enc(g))`.
+ The leaves are sorted as unsigned 32-byte big-endian integers. Equal leaves
  MUST NOT occur.
+ The row of leaves is padded with all-zero 32-byte leaves to the next power of
  two.
+ Each inner node is `SHA-256(0x01 || left || right)`. The root is the single
  remaining node. A tree with one leaf has that leaf as its root.

The `0x00` and `0x01` prefixes separate leaves from inner nodes, as in
Certificate Transparency #cite("RFC6962").

=== SHA-256 successor

For `eddsa-sha256-merkle-salted-2026`, let `id` be the ASCII suite identifier.
A quad digest uses the term encoding with the extended comparison-key profile.
The issuer sorts quad digests in strictly increasing unsigned big-endian order.
The tree contains at least one quad, with the count fitting in a `u32`.
For each canonical quad at zero-based index `i`, compute

```
q_i    = SHA-256(id || "/quad" || 0x00 || enc(s) || enc(p) || enc(o) || enc(g))
salt_i = HMAC-SHA-256(key = salt, data = id || "/leaf-salt" || 0x00 || u32be(i))
leaf_i = SHA-256(id || "/leaf" || 0x00 || q_i || salt_i)
```

The domain suffixes are ASCII. The private issuance salt `salt` is the
uniformly sampled 32-byte salt carried in the holder's credential.
The leaf row follows quad-digest order. Pad with all-zero 32-byte leaves to the
next power of two and compute inner nodes as `SHA-256(0x01 || left || right)`.
A tree with one quad has its salted leaf as the root.

== Signed message

For the SHA-256 members, let `n` be the number of quads, `root` the tree root,
`salt` the 32-byte salt,
and `config` the SHA-256 digest of the RDFC-1.0 canonical proof configuration
(the proof without `proofValue`). The #dfn[signed message] is the 32 bytes

```
SHA-256(id || 0x00 || salt || n as u32 big-endian || root || config)
```

where `id` is the ASCII suite identifier.

Each SHA-256 identifier fixes its tree profile and gives the signed message a
distinct domain. Issuing the same canonical quads twice with different salts
retains the original SHA-256 profile's leaves and root and changes its signed
messages. The successor and Poseidon2 also change the leaves and root.

= Algorithms

== Proof creation

The SHA-256 members use the following steps. The Poseidon2 member uses its
field-native tree and message below, samples a canonical field salt, and signs
with the existing Schnorr-over-Baby-Jubjub scheme instead.

+ Canonicalize the credential and the proof configuration with RDFC-1.0.
+ Draw a fresh, uniformly random 32-byte salt.
+ Compute the leaves, the root and the signed message.
+ Sign the message with Ed25519 for either Ed25519 suite, or with
  ML-DSA-44 (pure, empty context) for `mldsa44-sha256-merkle-2026`.
+ Set `proofValue` to the multibase encoding of the signature followed by the
  salt.

== Proof verification

A verifier that holds the whole credential, including the salt, checks that the
configuration contains one cryptosuite statement naming the accepted suite. It
then recomputes the tree and signed message using that suite's rules and verifies
the signature. Ed25519 verification MUST reject non-canonical encodings and
small-order keys.

For the SHA-256 successor, the object of the cryptosuite statement MUST be a
literal of datatype `xsd:string` or `https://w3id.org/security#cryptosuiteString`.
The successor's N-Quads issuance and verification interfaces MUST reject proof
configurations containing a `sec:proofValue` predicate. A whole-credential
verifier checks the decoded 96-byte proof value length before canonicalization.
The successor uses RDFC-1.0 Appendix A serialization for blank-node hashing and
canonical output. The native implementation applies independent byte, parsed quad
and canonicalization work limits to the document and configuration. Verification
also caps the document's physical line count.

== Use in proofs of query answers

A proof system that evaluates a SPARQL query over credentials secured with these
suites receives the quads in the member's canonical order, the configuration and
the salt as private input. It recomputes every leaf from the terms, checks strict
leaf order for the original SHA-256 profile or strict quad-hash order for the
SHA-256 successor and Poseidon2 member, and rebuilds the signed message.
The successor's issuance salt and derived leaf salts MUST stay private.
The answer is then computed over exactly those quads. Whenever a proof consumes
a comparison key for value semantics, it
MUST recompute the key from a bound lexical opening; a mismatching key makes the
proof fail. A holder can hold the same credential under several salts, so a proof
that rejects duplicate credentials MUST compare their private canonical quad
sequences, or the original SHA-256 profile's unsalted root, rather than their salted
messages. Any order the proof makes public, such as the order of revealed messages,
MUST depend only on salted values; an order by the
unsalted root would let a verifier compare a private credential with a known
one.

- In `hidden` mode the signature is also private input, and the proof verifies
  it against a key the verifier authorized.
- In `revealed` mode the proof outputs the signed message; the verification
  method is carried by the outer presentation. The verifier checks the presented
  signature over that message. The
  holder reveals only the signature bytes, never the full `proofValue`: the tree
  salt MUST stay private to the holder, because a verifier that learns it can
  confirm guesses of the credential's content. The
  verifier learns a salted digest, so it cannot confirm guesses about the
  credential, but presentations of the same credential are linkable through the
  message and the signature.

= The Poseidon2 member

`schnorr-poseidon2-merkle-2026` is implemented by the native
`sparq-merkle-suite` crate and `zk/noir-query/core`. It is research grade and
externally unaudited. It uses the existing Poseidon2 sponge over the BN254 scalar
field, with width 4, rate 3, 8 full and 56 partial rounds, and the existing Schnorr
over Baby Jubjub relation. The older commitment methods are unchanged.

== Domains and byte packing

A domain is the unsigned big-endian integer of its eight-byte ASCII label:
`MS26TERM`, `MS26QUAD`, `MS26SALT`, `MS26LEAF`, `MS26NODE`, `MS26MESG`,
`MS26TYPE`, `MS26LANG`, `MS26SUIT`, `MS26META` and `MS26GRPH`. These denote term bytes, quad hashes,
leaf-salt derivation, salted leaves, tree nodes, signed messages, datatype
identifiers, language identifiers, suite identifiers, proof metadata and synthetic
credential graph names respectively.

Let `B(domain, bytes)` be `P(domain, byte_length, chunks...)`. Pack each consecutive
group of at most 31 bytes as an unsigned big-endian field integer; the last group
retains its actual width, with no appended zero bytes. The byte length is always
absorbed. An empty byte string has no chunks. These integers fit strictly below
the field modulus, and the existing sponge also binds its field-input length.
A bounded lexical opening MUST constrain all bytes beyond its length to zero.
Changing a circuit's byte capacity does not change the hash.

== Terms, quads and salted trees

The field encoding is `encF(t) = P(kind(t), B(term_domain, enc'(t)), key(t))`,
where `enc'(t)` is the typed byte encoding without its comparison key and the
complete key is one field integer, zero for non-literals. Datatype and language
identifiers use `B` under their own domains. A term cell MUST bind its kind,
encoding, key class, key, datatype and language identifiers to the same opening.
For opened RDF terms the query method uses `P(kind(t), B(term_domain, enc'(t)))` for identity.
The default-graph marker retains its field encoding. Equality of blank nodes also
requires the same credential scope. Triple terms are not admitted.

A quad hash is `q = P(quad_domain, encF(s), encF(p), encF(o), encF(g))`.
The issuer orders quads by their canonical unsigned `q` values, strictly
increasing, rejecting duplicates. For the zero-based index `i`, derive
`salt_i = P(salt_domain, salt, i)` and the leaf
`P(leaf_domain, q_i, salt_i)`. The private tree salt is a fresh uniformly sampled
canonical field element. It MUST NOT appear as a public input or output.
Pad leaves with zero to the next power of two and hash inner nodes as
`P(node_domain, left, right)`. A sole leaf is its own root. The tree is the
minimal tree for the exact positive count, independent of compiled capacity.
Padding quad cells and leaf-salt witness slots MUST be canonical zero.

== Message and signature modes

The suite identifier is `B(suite_domain, "schnorr-poseidon2-merkle-2026")`.
Let `c1` and `c0` be the unsigned high and low 128-bit halves of the SHA-256
digest of the canonical proof configuration. The signed message is
`P(message_domain, suite, salt, n, root, c1, c0, metadata)`. A signature therefore binds
the suite, private salt, exact quad count, salted root, complete configuration and
the opened proof metadata. Let
`metadata = P(metadata_domain, created_enc, multikey_enc, method_enc)`. The creation
term and verification-method IRI are the singleton options of the proof node;
canonical zero denotes absence. Issuance and native verification extract them
from the canonical configuration. This revision binds these opened options
explicitly in addition to the configuration digest.
Use the existing Poseidon2-challenge Schnorr signer and verifier over Baby Jubjub.

In hidden mode, the issuer-key coordinates and verifier-agreed configuration
digest halves are public inputs; the circuit checks the signature and releases
no credential output. In revealed mode, the same issuer-key coordinates and agreed configuration digest
halves are public inputs and the sole credential output is the salted signed message.
The verifier checks its signature externally. Both modes keep term openings,
keys, quad hashes, count, root, tree salt, leaf salts and signature witnesses
private. No public credential value is an unsalted hash or ordered by one.

== Authenticated envelope openings

The complete opener returns an internal authenticated table, its exact count and
derived root, the creation term and instant, the verification-method IRI and the
key's Multikey literal. These are private proof state. Every cell comes from a
raw typed opening; property reads scan the complete signed table and refuse
duplicate singleton values. The default-graph credential subject and its
`cred:validFrom` / `cred:validUntil` objects are derived from that table.

Creation and validity times are checked lexical openings with exact UTC
millisecond keys. Absence, an unsupported value or an unknown creation is
represented explicitly as unknown, never as an actual zero instant. The envelope
MUST refuse a required validity check that depends on unknown creation; when
both explicit bounds are absent it uses known creation as the inclusive start.

The internal Baby Jubjub Multikey profile is lower-case base16 Multibase, with
header `f`, followed by unsigned-varint private-use multicodec `0x300001`
(bytes `81 80 c0 01`) and uncompressed canonical big-endian field coordinates
`x` then `y`, each as 32 bytes. It is not a registered interoperable codec.
The key cell is an `xsd:string` literal derived from the checked verification
point. Both modes bind that same cell into the metadata digest.

Status purpose is an opened string literal, not a supplied field identifier.
Status list index is an opened decimal string parsed in-circuit as an unsigned
integer; signs, empty strings and overflow refuse. The envelope obtains these
cells through authenticated property reads before applying status policy.

A per-credential graph name is a synthetic blank cell with encoding
`P(graph_domain, request_digest_high, request_digest_low, credential_index)` and
scope `credential_index + 1`. It cannot alias an issuer-supplied blank-node label.
The request digest and dataset position are fixed by generated request wiring.
This name is generated after credential authentication and is not an issuer
term that can be opened as an ordinary lexical label.

== Lexical comparison-key checks

Every value-consuming gadget MUST open the lexical bytes and recompute both
comparison-key class and payload. Only that constructor produces a key-checked
cell. Integer-derived built-in datatypes use the decimal class after checking
their datatype's value bounds. XML Schema supplies no other built-in non-integer
derivatives of decimal; unknown custom datatype IRIs have no key.

Timezone-free dates get class `0x08`. A valid timezoned date gets `0x7F`, because
the day ordinal cannot retain timezone offsets or the engine's partial order
when timezone presence differs; this member adds no separate zoned-date class. Classes
`0x00` and `0x7F` establish no order; equal prefixes in class `0x07` establish no
order either. Float lexical parsing computes exact round-to-nearest-even before
forming the existing IEEE key, including subnormals and overflow.

#note[The detached zkVM model still holds a second copy of the earlier SHA-256
implementation. Its guest compilation and lockfiles are frozen by the
orchestrator. Every new caller uses the new crate; required-CI tests include the
model source directly and compare fixed/generated encodings, keys, leaves, trees,
messages, issuance and verification. The original SHA-256 member keeps the frozen
key profile. The successor and the field-native member use the extended datatype
profile. The successor has native issuance and verification. Guest adoption is
tracked with the next guest re-freeze under issue #7391.
The previous Poseidon2 draft used truncated SHA term hashes and unsalted leaves;
this revision replaces both before fixing the implemented member's vectors.]

= The indexed Poseidon2 member

`schnorr-poseidon2-merkle-pos-2026` adds signed index trees to the Poseidon2
member, so a proof can open the quads a query reads instead of recomputing every
signed quad. It is research grade and externally unaudited.
`schnorr-poseidon2-merkle-2026` is unchanged, keeps its own identifier, message
domain and tree profile, and a verifier that does not accept the indexed
identifier is never offered an indexed credential. Everything the Poseidon2
member specifies for terms, keys, quad hashes, leaf salting, padding, the proof
configuration, metadata and the two signature modes applies unchanged here.

== Issuance conditions

An indexed credential MUST place every quad in the default graph, MUST carry
exactly one `VerifiableCredential` root with exactly one `cred:issuer` IRI, MUST
NOT use the reserved `vcq:verifiedIssuer` predicate, and MUST NOT contain a
literal object whose comparison-key class is `0x7F` or `0x02`. A value of class
`0x7F` has no side of an interval at all. A value of class `0x02` has a side,
but it sorts outside every exact class while the query language still compares
it against them, so an interval over an exact class could pass over it.
Issuance MUST refuse each of these, rather than place the quad arbitrarily.
Issuance MUST also refuse a repeated index key, which cannot arise while two
distinct terms have distinct identities.

== Index order

The #dfn[index key] of a quad `(s, p, o, g)` under the P-O-S order is

```
(identity(p), key(o), identity(o), identity(s), identity(g))
```

compared lexicographically, each component as an unsigned 32-byte big-endian
field integer. `identity` is the key-independent RDF identity
`P(kind(t), B(term_domain, enc'(t)))` of the Poseidon2 member and `key(o)` is the
complete comparison key, zero for a non-literal object. The key determines the
quad, so two distinct quads of one credential never share an index key; issuance
MUST refuse a repeated key rather than break the tie.

Because the object's comparison key precedes its identity, the quads sharing a
predicate are grouped by value, and because the key's first byte is its class,
one comparison class occupies a contiguous span inside that group.

== Index trees and the signed message

The issuer builds the quad-hash-ordered tree of the Poseidon2 member and, over
the same quad hashes placed in index-key order, one #dfn[index tree], salting
each leaf with its zero-based position in that order and padding to the next
power of two as before. Let `root` be the quad-hash-order root, `pos` the P-O-S
index root and `issuer` the framed digest `B(term_domain, enc'(i))` of the single
`cred:issuer` IRI. The signed message is

```
P(message_domain, suite, salt, n, P(root, pos, issuer), c1, c0, metadata)
```

with `suite = B(suite_domain, "schnorr-poseidon2-merkle-pos-2026")` and `c1`,
`c0`, `metadata` and `n` exactly as in the Poseidon2 member. One signature
therefore binds both roots, the exact quad count and the issuer's identity. A
proof that never recomputes the quads can still authorize the issuer, because
`issuer` is inside the signed message and is checked against the verifier's
issuer set.

Positions in an index tree are private. Leaves stay salted, so an opened path
reveals nothing about its siblings to the verifier.

== Opening conditions

Either opening is admitted only for a plan whose optional envelope consumers are
empty, so that issuer authorization — which is always enforced, and which an
indexed opening takes from the signed issuer digest — is the only policy the
proof carries. A plan with a holder-binding, status, validity or freshness
consumer, or with a closed-graph operator, keeps the Poseidon2 member's full
recomputation. The choice is never a silent downgrade: it is in the plan hash.

== Presence opening

For a plan whose answer is witnessed by the quads it names, the witness supplies,
for each opened quad, its position in an index tree and the Merkle path to the
signed index root. The circuit checks each path and places the opened quads into
the scan input. The plan form MUST be `ASK`, and the circuit MUST additionally
assert that the released answer is true: a partial scan input can only lose
answers, so an asserted true `ASK` over a subset of the signed quads is an `ASK`
that is true over all of them.

That argument needs the plan to be monotone in the scan input, so the plan MUST
contain no negation, no aggregate and no other closed-world operator. The
remaining operators — unit, scan, values, join, filter, projection and
distinctness — are each monotone, and a filter expression is a predicate on one
row, so a plan built from them answers `true` on a superset whenever it answers
`true` on a subset. `LIMIT` and `OFFSET` are excluded as well. Non-emptiness
survives both of them, so that exclusion is conservative rather than necessary;
it keeps the admitted language to the operators whose monotonicity is stated
here.

== Sorted-range opening

For a triple pattern whose bound positions are a prefix of an index order,
optionally with a conjunction of one-sided comparisons on the next position
inside one comparison class, the witness supplies the start position of the
matching run, its leaves with their paths, and the two bracketing leaves at
`start - 1` and `start + len`, each with its path. The circuit checks:

+ every path reaches the signed index root, with the fold taken over the signed
  count `n`, and every unused sibling of the compiled depth is zero;
+ `start + len <= n`, and the run's positions are exactly `start .. start + len`;
+ the leaf before the run exists and compares strictly below the pattern when
  `start > 0`, and otherwise the run starts at the tree's first leaf;
+ the leaf after the run exists and compares strictly above the pattern when
  `start + len < n`, and otherwise the run ends at the signed count;
+ every opened run leaf compares equal to the pattern, where "compares" means the
  three-way comparison of the leaf's index key against the pattern's bound
  positions and interval; wherever that comparison reads a comparison key, the
  key is the one recomputed in-circuit from the opened lexical bytes, never the
  one the issuer supplied;
+ the index keys of two adjacent opened leaves rise strictly. This comparison
  reads the same object cell as the one above: the key recomputed from the
  opened lexical bytes where the pattern compares object values, and otherwise
  the key the leaf carries, which the quad hash commits and the path check
  binds to the signed root. A pattern that compares no object value is decided
  by term identity alone, so no key enters its run condition.

The opened run is then exactly the set of signed quads the comparison places
inside the pattern. That set contains every signed quad matching the pattern,
because a position the comparison does not constrain is one the comparison
ignores, so the scan input is a complete scan table over the credential, exactly
as a full opening's is. An empty run proves absence, and exact `SELECT` and joins
over such scans stay exact.

The strict-ascent check decides no question about a value, so it is not a
value-consuming gadget in the sense of the lexical comparison-key checks above:
it uses the key as an ordinal to witness that the opened leaves are distinct and
in the issuer's order. Contiguity itself does not rest on it. Each opened leaf
proves its own position against the signed root, and the positions are asserted
to be exactly `start - 1 .. start + len + 1`, so a leaf cannot be presented twice
whatever its key says.

A verifier relies on the issuer for the index tree being sorted by the index key
over the whole signed set, as it relies on the issuer for the signed count `n`;
the identifier in the signed message is what states that order. The circuit's own
checks establish that the opened leaves are genuine leaves of the signed tree, at
consecutive positions, strictly ascending, inside the pattern, and bracketed
either by genuine leaves outside it or by the signed ends.

== Plan selection and capacity

The choice between a sorted-range opening, a presence opening and the Poseidon2
member's full recomputation belongs to the verifier's plan, is part of the plan
hash, and is therefore visible to the verifier before it accepts a proof. The
holder never chooses it. The opened-run capacity per scan and credential is a
public bound of the request. A run longer than that capacity has no proof and
MUST be reported as a named capacity refusal, never truncated.

An opening is not, by itself, the smaller circuit. It pays for a Merkle path per
opened leaf, for the two bracketing leaves, and for recomputing a comparison key
inside the circuit, while the full recomputation pays for the signed quad count.
On a credential whose signed quad count is near the opened run, the full
recomputation can be the smaller of the two. Which profile a plan should select
is therefore a measurement, not a consequence of the shape.

= Security and privacy considerations

#table(
  columns: (auto, 1fr, 1fr, 1fr),
  [*Property*], [*Ed25519/SHA-256 editions*], [*schnorr-poseidon2*], [*mldsa44-sha256*],
  [Unforgeability, classical], [Ed25519], [Discrete log on Baby Jubjub], [ML-DSA-44],
  [Unforgeability, post-quantum], [None], [None], [ML-DSA-44],
  [Tree binding], [SHA-256 collision resistance], [Poseidon2 collision resistance],
    [SHA-256 collision resistance],
  [Revealed message], [Salted SHA-256], [Salted Poseidon2], [Salted SHA-256],
)

- *Hidden mode.* What the verifier learns beyond the answer depends only on the
  proof system's zero-knowledge property, not on the suite.
- *Revealed mode.* The verifier learns the signed message, the signature and the
  verification method. These are the same in every presentation of a credential,
  so such presentations are linkable. The salt prevents the verifier from
  confirming guessed content. An `eddsa-rdfc-2022` presentation in revealed mode
  exposes unsalted document hashes, so it does allow such guesses.
- *Salt.* A reused or low-entropy salt removes that protection. Issuers MUST use
  a fresh salt for each credential.
- *Quantum adversaries.* A quantum adversary able to compute discrete logarithms
  can forge Ed25519 and Baby Jubjub signatures. Only the ML-DSA-44 member resists
  forgery by such an adversary. The hash-based tree and the salted message keep
  their binding and hiding against quantum adversaries, with security margins
  reduced by generic quantum search. Whether a hidden-mode proof stays sound is
  a property of the proof system: pairing-based proofs do not resist such an
  adversary.
- *Comparison keys.* Keys add no information beyond the lexical form. They are
  disclosed only where a proof discloses a leaf.
- *Completeness.* A signature covers one credential. A holder can still choose
  which credentials to present unless the verifier fixes them in advance.
- *Index trees.* An indexed presentation adds one more root and the issuer's
  identity to the same signed message, and its openings keep positions, paths and
  siblings private. What a verifier can conclude from a sorted-range opening
  rests on the issuer having built the tree in the order the identifier names,
  as the quad count already rests on the issuer; the circuit establishes the rest
  of the argument. A holder presenting an indexed credential discloses, through the plan
  hash, which scans were opened this way and with what run capacity.

= Test vectors

The quad
`_:c14n0 <http://ex/balance> "1250.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .`
has the leaf

```
8c4a491021d82e07c77c748df8c123d9721163cb8da614c7d21a4aef901c1146
```

Together with `<urn:vc:1> <http://ex/name> "Alice"@en .`, the root is

```
311072a0f565868c243e392ea085e4c2fe752b39751e0707bcd7e42c78683682
```

With 32 bytes of `0x07` as the salt, a quad count of 2 and 32 bytes of `0x09` as
the configuration digest, the `eddsa-sha256-merkle-2026` signed message is

```
d79eb8afe1cbb6c7c146089a2522aa54a6a875176585d135a39d129d50be81a8
```

Its Ed25519 signature under the RFC 8032 section 7.1 TEST 1 key (public key
`d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a`) is

```
82f02d82b9845d064bae00df4668950cc03007af33ca6e9970ea0f5514b62eca
4af505ea8ada76d779bcfc7fa06dcafd997be37abedb75ff6a5ea2ef0bf33501
```

= References

#references((
  ("FIPS204", [Module-Lattice-Based Digital Signature Standard. NIST FIPS 204, 2024.]),
  ("RDF-CANON", [RDF Dataset Canonicalization. W3C Recommendation, 2024.]),
  ("RFC2119", [Key words for use in RFCs to Indicate Requirement Levels. IETF RFC 2119.]),
  ("RFC6962", [Certificate Transparency. IETF RFC 6962.]),
  ("RFC8032", [Edwards-Curve Digital Signature Algorithm (EdDSA). IETF RFC 8032.]),
  ("SPARQL11-QUERY", [SPARQL 1.1 Query Language. W3C Recommendation, 2013.]),
  ("VC-DATA-INTEGRITY", [Verifiable Credential Data Integrity 1.0. W3C Recommendation, 2025.]),
  ("VC-DI-EDDSA", [Data Integrity EdDSA Cryptosuites v1.0. W3C Recommendation, 2025.]),
  ("ZKSPARQL", [zkSPARQL: Zero-Knowledge Query Proofs over SPARQL. sparq Unofficial Proposal Draft.]),
  ("ZKSPARQL-ANSWERS", [Zero-knowledge SPARQL answers: query requests and answer presentations. sparq Unofficial Proposal Draft.]),
))
