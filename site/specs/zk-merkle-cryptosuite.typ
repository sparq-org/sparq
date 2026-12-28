#import "_lib/spec.typ": spec-head, sotd, intro-section, references, dfn, note, cite, heading-anchor

#set document(title: "Merkle-Root Cryptosuites for RDF Verifiable Credentials")
#set text(size: 11pt)
#set par(justify: true)
#set heading(numbering: "1.")
#show heading: heading-anchor
#show table: set par(justify: false)
#set table(align: left)

#let rid(id) = context {
  let tag = "[" + id + "]"
  if target() == "html" {
    html.elem("span", attrs: (class: "req-id", id: "req-" + lower(id)), tag)
  } else { text(size: 8pt, weight: "bold", fill: rgb("#555"), tag) }
}

#let moved(id) = context {
  if target() == "html" {
    html.elem("span", attrs: (class: "req-moved", id: "req-" + lower(id)), id)
  } else { text(id) }
}

#let requirement(base, id) = context {
  if target() == "html" {
    let class = if base == "" { "req-ref" } else { "main-ref" }
    html.elem("a", attrs: (class: class, href: base + "#req-" + lower(id)), id)
  } else { text(id) }
}
#let rref = requirement.with("")
#let mreq = requirement.with("../zksparql-answers/")
#let enc = requirement.with("../zk-term-encodings/")
#let sig = requirement.with("../zk-signature-algorithms/")

#let section(source, name, bare: false) = context {
  if target() == "html" {
    html.elem("a", attrs: (class: "main-ref", href: "../" + lower(source) + "/#" + name), raw(name))
  } else if bare { raw("<" + name + ">") } else [#cite(source) #raw("<" + name + ">")]
}
#let msec = section.with("ZKSPARQL-ANSWERS")
#let esec = section.with("ZK-TERM-ENCODINGS")
#let ssec = section.with("ZK-SIGNATURE-ALGORITHMS")

#spec-head()

#intro-section("abstract", "Abstract")[
  In six Data Integrity cryptosuites, the issuer canonicalizes an RDF credential and builds one leaf per quad in each Merkle tree. The issuer signs a message covering the roots, quad count, fresh randomness and proof configuration. A proof method can recompute this message privately from the holder's data. Literals carry comparison keys. A method can compare checked keys when their class permits it #cite("ZK-TERM-ENCODINGS"). Five cryptosuites use one tree. The sixth adds an index for exhaustive matches by predicate or by predicate and object.
]

#sotd()

This draft proposes product classes, a registry and test vectors for standardization. It relies on drafts for the issuance profile and signature modes (#cite("ZKSPARQL-ANSWERS")), term encodings, comparison keys and Poseidon2 (#cite("ZK-TERM-ENCODINGS")) and two signature algorithms (#cite("ZK-SIGNATURE-ALGORITHMS")). The research prototypes lack an external security audit. See @sec-mrk-status and #cite("ZKSPARQL-IMPL") for each cryptosuite's status.

= Introduction <sec-mrk-intro>

This section is non-normative. Its subsections are normative.

In `eddsa-rdfc-2022` (#cite("VC-DI-EDDSA"), #msec("sec-profile-rdfc") step 4), issuers sign the digest of canonical proof options followed by the digest of the canonical credential without `proof`. Verification within a computation requires whole-document canonicalization #cite("RDF-CANON") and hashing. A `vcq:MerkleRoot` opening (#msec("sec-profile-merkle")) reads quad data, a secret salt and the configuration digest (@sec-mrk-terminology).

*Table 1. Roles and algorithms* (#msec("sec-modes"))
#table(columns: (auto,1fr),
  table.header([*Role*],[*Operation*]),
  [Issuer],[Create Proof (#rref("MRK-43"))],
  [Holder],[Verify Proof within Obtain Credential Graph (#msec("sec-profile-merkle"))],
  [Proof method],[Every member supports whole-tree openings. PI (Table 2) can also open selected quads by path or open no quads. With no paths, both roots and the issuer digest are private inputs (#rref("MRK-56")). In hidden mode the computation checks the signature.],
  [Verifier],[In revealed mode, check each signature through Signature Verification on records (#msec("sec-alg-records")) or Verify Proof through Obtain Credential Graph on whole credentials (#mreq("VCQ-MOD-3")).],
)

Poseidon2 and Baby Jubjub, the Schnorr curve, use the same prime field. ML-DSA-44 is designed to resist quantum adversaries.

== Terminology <sec-mrk-terminology>

#table(columns: (auto,1fr),
  table.header([*Source*],[*Adopted terms*]),
  [#cite("VC-DATA-MODEL-2.0")],[Verifiable credential (credential), issuer, holder, verifier],
  [#cite("VC-DATA-INTEGRITY")],[Data integrity proof, cryptosuite, proof options, verification method, unsecured and secured data documents, input document (§4)],
  [#cite("CID")],[Multikey, multibase],
  [#cite("RDF12-CONCEPTS")],[Quad, IRI, literal, blank node, lexical form, datatype, language tag, base direction],
  [#cite("RDF-CANON")],[Canonical N-Quads],
  [#msec("sec-terminology")],[Issuance profile, issuer proof (here the credential's data integrity proof), issuer signature, signed message (here 32 bytes), answer presentation, proof method, method proof, statement, witness, holder and verifier services, stored request, dataset commitment, credential graph, credential check, secured view],
  [#mreq("VCQ-PRE-5")],[Revealed signature record],
  [#msec("sec-trust")],[Open issuers],
  [#msec("sec-modes")],[Hidden and revealed signature modes (Table 1)],
)

A #dfn[member] is a registered cryptosuite (@sec-mrk-members). The #dfn[proof configuration] is the RDF dataset that #rref("MRK-47") step 4 derives from the proof options and the document's `@context`. Its canonical N-Quads in UTF-8 form the #dfn[canonical proof configuration] (`config`). A #dfn[digest] is a fixed-length hash output.

The term encoding `enc(t)` starts with kind byte `κ` (#enc("ENC-1"), Table 1 of #cite("ZK-TERM-ENCODINGS")). The form `enc'(t)` omits the literal's 31-byte comparison key, which depends on the member, datatype and lexical form (#esec("sec-enc-terminology")). #esec("sec-enc-keys") defines the base and extended key profiles. #enc("ENC-4") defines the legacy timezone reading. #enc("ENC-5")–#enc("ENC-7") govern key checks and comparisons.

#cite("ZK-SIGNATURE-ALGORITHMS") defines Schnorr over Baby Jubjub and stateful hash-based signatures over Poseidon2, including one-time keys, signature trees, key identifiers and leaf indices.

The verifier service checks method proofs against #dfn[public inputs] computed from the stored request and answer presentation. The holder service supplies the witness as #dfn[private inputs] to the computation.

Transformation produces #dfn[canonical quads] with RDFC-1.0 blank node labels #cite("RDF-CANON"). A #dfn[quad hash] is the member's digest of a quad's four term encodings. The #dfn[tree salt] is fresh randomness per credential (#rref("MRK-26")). Each #dfn[leaf salt] derives from the tree salt and leaf position.

A #dfn[Merkle tree] is a binary tree. Each bottom node (a #dfn[leaf]) holds a quad hash, its digest with a leaf salt, or padding. Each parent hashes its left child followed by its right child. The #dfn[Merkle root] is the top value. A #dfn[hash profile] specifies term and quad hashes, leaves, parent nodes and the signed message.

An #dfn[opening] authenticates credential data against the signed message within the computation. For the indexed member (PI), an opening can authenticate the issuer digest alone (#rref("MRK-56")). A whole-tree opening rebuilds the tree from every quad (PI's primary tree under #rref("MRK-53")). A path opening derives a root from one quad, its position and sibling digests. A range opening checks index paths for consecutive quads (a #dfn[run]) and their immediate neighbours, if any (@sec-mrk-partial). An #dfn[opened quad] is one the opening returns.

#esec("sec-enc-terminology") defines `(s,p,o,g)`, the default-graph marker, `0x`, `||` and big-endian order. Positions start at zero. `n` counts quads per credential here and credentials in #cite("ZKSPARQL-ANSWERS"). `u32(x)` encodes an unsigned integer in four big-endian bytes.

#table(columns: (auto,1fr),
  [`sec:`],[`https://w3id.org/security#`],
  [`xsd:`],[`http://www.w3.org/2001/XMLSchema#`],
  [`rdf:`],[`http://www.w3.org/1999/02/22-rdf-syntax-ns#`],
  [`cred:`],[`https://www.w3.org/2018/credentials#`],
  [`vcq:`],[`https://w3id.org/sparq/vcq#`],
)

== Conformance <sec-mrk-conformance>

This cryptographic suite specification (#cite("VC-DATA-INTEGRITY") §3) is normative except for the abstract, status, designated non-normative sections, diagrams, examples and notes. Only uppercase MUST and MUST NOT carry BCP 14 meanings (#cite("RFC2119"), #cite("RFC8174")). Each bracketed `MRK-<n>` identifier governs its paragraph, steps and subsequent paragraphs up to the next identifier or heading. Definitions and imported rules retain their scope.

Conformance requires meeting all requirements assigned to the class for the implemented members (@sec-mrk-req-index). Processors and openings each implement at least one member.

#table(columns: (auto,auto,1fr),
  table.header([*Code*],[*Product class*],[*Definition*]),
  [D],[Conforming proof],[A data integrity proof satisfying @sec-mrk-proof],
  [I],[Issuing processor],[A processor implementing Create Proof],
  [V],[Verifying processor],[A processor implementing Verify Proof and Signature Verification],
  [O],[Conforming opening],[The part of a proof method that authenticates credentials under @sec-mrk-opening or @sec-mrk-partial and uses the outputs],
  [M],[Proof method specification],[A document defining a method with a conforming opening],
  [S],[Member specification],[A document defining a further member],
)

#rid("MRK-1") A conformance claim MUST name the class and members and, for processors, include the limits set under #rref("MRK-28").

== Members <sec-mrk-members>

*Table 2. Member registry*

#[
#set text(size: 8pt)
#table(columns: (auto,auto,auto,auto,1fr), inset: 3pt,
  table.header([*Identifier (abbreviation)*],[*Hash profile*],[*Key profile*],[*Signature*],[*Openings*]),
  [`eddsa-sha256-merkle-2026` (E)],[Original SHA-256],[Base],[Ed25519],[Whole tree],
  [`eddsa-sha256-merkle-salted-2026` (ES)],[Salted SHA-256],[Extended],[Ed25519],[Whole tree],
  [`schnorr-poseidon2-merkle-2026` (PS)],[Poseidon2],[Extended],[Schnorr],[Whole tree],
  [`mldsa44-poseidon2-merkle-2026` (ML)],[Poseidon2],[Extended],[ML-DSA-44],[Whole tree],
  [`lms-poseidon2-merkle-2026` (PL)],[Poseidon2],[Extended],[Hash-based],[Whole tree],
  [`schnorr-poseidon2-merkle-pos-2026` (PI)],[Indexed Poseidon2],[Extended],[Schnorr],[Whole tree, path, range],
)
]

A member identifier fixes all of that member's encodings (#rref("MRK-57")). The hash profile determines whether a member is a SHA-256 or Poseidon2 member.

E, ES, PS and ML accept only configurations satisfying #rref("MRK-29") and #rref("MRK-30"). E, PS, PL and ML also apply #rref("MRK-62"). E, PS and ML use the legacy timezone reading (#enc("ENC-4")).

#rid("MRK-2") Processors MUST use the algorithms of the member named by the issuer proof's `cryptosuite` and MUST refuse issuer proofs naming unsupported members.

#rid("MRK-57") A member specification MUST assign a new identifier to each new member. It MUST specify every Table 2 field, the Multikey encoding and key validity rule (@sec-mrk-vm), the proof bytes (@sec-mrk-proof), the signed message and a Table 5 column pair assessing classical and quantum security. Any encoding change MUST take a new identifier. The identifier `mldsa44-sha256-merkle-2026` is reserved and MUST NOT name a member.

= Data Model <sec-mrk-data>

Apply #enc("ENC-1") through #enc("ENC-10") with the member's profiles from Table 2 and its #enc("ENC-4") timezone reading. Schnorr follows #ssec("sec-sig-schnorr") and hash-based signatures follow #ssec("sec-sig-hbs").

== Verification methods <sec-mrk-vm>

The verification method is a #cite("CID") Multikey. Its `publicKeyMultibase` string is the public key's #dfn[Multikey encoding]. Base58-btc multibase prefixes `z` to the output of #cite("CID") Example 18 using the alphabet in §2.4. Decoding requires `z` followed only by characters from that alphabet and applies Example 19 to the suffix. These examples override §3.1 step 5 and §3.2 step 8.

*Table 3. Public keys including multicodec*
#table(columns: (auto,auto,1fr,auto),
  table.header([*Algorithm*],[*Multibase*],[*Bytes in order*],[*Key validity rule*]),
  [Ed25519],[`z` base58-btc],[`0xed 0x01` then 32 bytes (#cite("VC-DI-EDDSA") §2.1.1)],[#enc("ENC-12")],
  [Schnorr],[`f` lowercase base16],[#ssec("sec-sig-keys") Table 1],[#sig("SIG-6")],
  [ML-DSA-44],[`f` lowercase base16],[`0x84 0x80 0xc0 0x01` then the key digest, a field element in 32 big-endian bytes (#rref("MRK-65"))],[#rref("MRK-65")],
  [Hash-based],[`f` lowercase base16],[#ssec("sec-sig-keys") Table 1],[#sig("SIG-6")],
)

Replacing a private-use prefix (Schnorr, ML-DSA-44 or hash-based) with a registered prefix triggers #rref("MRK-57"). The ML-DSA-44 prefix encodes the private-use code `0x300004` as a variable-length integer.

#rid("MRK-3") Processors and openings MUST apply the member's key validity rule in Table 3 and reject every failing key.

#rid("MRK-65") The #dfn[raw key] of ML is the ML-DSA-44 public key of exactly 1312 bytes #cite("FIPS204"). Its #dfn[key digest] is `B(MS26MLDK, raw key)`. A Multikey of ML is valid if it decodes to exactly 36 bytes that begin with `0x84 0x80 0xc0 0x01` and whose last 32 bytes, read big-endian, are below r. Whoever checks an ML signature MUST obtain the raw key besides the Multikey and MUST reject it unless its key digest equals the one in the Multikey. A revealed signature record carries the raw key (#mreq("VCQ-PRE-5")). In the algorithms below, `publicKey` of ML is the raw key.

== Proof representations <sec-mrk-proof>

#rid("MRK-39") An issuer proof MUST be a single map with exactly the string-valued fields in the table below (#cite("VC-DATA-INTEGRITY") §2.1). Only `created` is optional. Create Proof and Verify Proof refuse any other field, including `expires`, `domain`, `challenge`, `nonce`, `previousProof`, `id` and `@context`.

#table(columns: (auto,1fr),
  [`type`],[`DataIntegrityProof`],
  [`cryptosuite`],[Member identifier],
  [`verificationMethod`],[The value is a valid #cite("CID") §3.3 URL and an absolute IRI identifying a verification method under @sec-mrk-vm. Create Proof and Verify Proof require this even when the key is supplied.],
  [`proofPurpose`],[`assertionMethod`],
  [`proofValue`],[Base58-btc multibase of proof bytes],
  [`created`],[`xsd:dateTimeStamp` lexical space #cite("XMLSCHEMA11-2")],
)

The #dfn[proof bytes] comprise the #dfn[signature bytes] (the issuer signature in the member's encoding) followed by the tree salt. The proof delivers the salt to the holder. #rref("MRK-34") and #mreq("VCQ-PRE-7") govern its release.

*Table 4. Proof bytes*
#table(columns: (auto,1fr,1fr),
  table.header([*Algorithm*],[*Issuer signature first*],[*Tree salt second*]),
  [Ed25519],[64 bytes #cite("RFC8032")],[32 bytes],
  [Schnorr],[64 bytes #sig("SIG-2")],[Field element, 32 big-endian bytes],
  [ML-DSA-44],[2420 bytes #cite("FIPS204")],[Field element, 32 big-endian bytes],
  [Hash-based],[4900 bytes #sig("SIG-4")],[Field element, 32 big-endian bytes],
)

#rid("MRK-4") Proof bytes MUST have the combined length in Table 4. A verifying processor MUST reject any other length.

#rid("MRK-5") For Poseidon2 members, the tree salt MUST encode an unsigned integer below the field order `r` (@sec-mrk-poseidon). A verifying processor MUST reject any other encoding.

== SHA-256 profiles and their signed message <sec-mrk-sha>

Both profiles use SHA-256 #cite("FIPS180-4"). The member identifier `name` and quoted strings use ASCII. The term encoding `enc` follows the member's key profile. Order digests as unsigned 32-byte big-endian integers. The index `i` is the position after sorting by quad hash. The configuration digest is `c = SHA-256(config)` (@sec-mrk-config).

#rid("MRK-15") In the original SHA-256 profile, processors and openings MUST compute each quad hash `q`, order quads by strictly increasing `q` and use `q` as the leaf.
```
q = SHA-256(0x00 || enc(s) || enc(p) || enc(o) || enc(g))
```

#rid("MRK-16") In the salted SHA-256 profile, processors and openings MUST order quads by strictly increasing hash `q_i` and derive each leaf salt and leaf using the tree salt `salt` and HMAC #cite("RFC2104").
```
q_i = SHA-256(name || "/quad" || 0x00 ||
        enc(s) || enc(p) || enc(o) || enc(g))
salt_i = HMAC-SHA-256(key = salt,
         data = name || "/leaf-salt" || 0x00 || u32(i))
leaf_i = SHA-256(name || "/leaf" || 0x00 || q_i || salt_i)
```

#rid("MRK-17") For both profiles, processors and openings MUST require `1 <= n < 2^32` and pad to the smallest power of two at least `n` with 32-byte zero leaves. They MUST replace consecutive pairs at each level with `SHA-256(0x01 || left || right)` until only `root` remains. A single leaf is its own root.

#note[The original profile uses the leaf and parent prefixes of #cite("RFC6962").]

#rid("MRK-18") A SHA-256 member's signed message MUST be `SHA-256(name || 0x00 || salt || u32(n) || root || c)`.

== Poseidon2 profile <sec-mrk-poseidon>

#esec("sec-enc-poseidon") defines the field of prime order `r`. Encode elements as unsigned integers in 32 big-endian bytes. #enc("ENC-9"), #enc("ENC-10") and Table 4 of #cite("ZK-TERM-ENCODINGS") define the field hash `P`, the domain-separated byte hash `B`, the domain labels, the term hash `encF(t)`, the term identity `id(t)` and the datatype and language identifiers.

#rid("MRK-21") Processors and whole-tree openings MUST require `1 <= n < 2^32`, order quads by strictly increasing hash `q_i` and compute the tree as follows. The tree salt `sigma` is a field element. Pad with zero field elements to the smallest power of two at least `n`. Replace consecutive pairs at each level with `node` until one root remains. A single leaf is its own root. Path and range openings MUST apply these formulas at each position read (#rref("MRK-54"), #rref("MRK-55")).
```
q_i = P(MS26QUAD, encF(s), encF(p), encF(o), encF(g))
sigma_i = P(MS26SALT, sigma, i)
leaf_i = P(MS26LEAF, q_i, sigma_i)
node = P(MS26NODE, left, right)
```

#rid("MRK-22") For PS, PL and ML, the signed message MUST encode `m` in 32 bytes. Use the ASCII bytes of the member identifier for `identifier`. Read the first and last 16 bytes of `c` (@sec-mrk-sha) as unsigned big-endian integers `c_1` and `c_0` respectively (#esec("sec-enc-poseidon")). The metadata digest `meta` uses the following inputs.
```
suite = B(MS26SUIT, identifier)
meta = P(MS26META, e_created, e_key, e_method)
m = P(MS26MESG, suite, sigma, n, root, c_1, c_0, meta)
```

#table(columns: (auto,1fr),
  table.header([*Input to `meta`*],[*Term whose hash `encF` supplies the input*]),
  [`e_created`],[The object literal of `created` in the configuration. If it is absent, `e_created = 0`.],
  [`e_key`],[The verifying public key's Multikey encoding],
  [`e_method`],[The required `verificationMethod` object IRI],
)

`e_key` hashes the issuer's Multikey encoding as an `xsd:string` literal. A holder key encoded as a `sec:multibase` literal under `sec:publicKeyMultibase` in a credential quad (#mreq("VCQ-CHK-3")) has class `0x00`.

== Indexed Poseidon2 member <sec-mrk-index>

#rid("MRK-58") For PI, issuing processors MUST refuse issuance and Hashing MUST fail unless the canonical quads meet all four conditions.

+ All quads use the default graph and exclude the predicate `vcq:verifiedIssuer`. Empty named graphs contribute no quads.
+ Exactly one node has type `cred:VerifiableCredential`. It has exactly one `cred:issuer` value, an IRI, and at least one `cred:credentialSubject` value.
+ Every literal object has a key class outside the set `{0x02, 0x7F}`.
+ Index keys (#rref("MRK-53")) are pairwise distinct.

#rid("MRK-53") PI's #dfn[primary tree] MUST follow #rref("MRK-21"). Its root is `root_0`. The #enc("ENC-10") term hash includes the comparison key.

A quad's #dfn[index key] is `(id(p), k(o), id(o), id(s), id(g))`, where `k(o)` follows #enc("ENC-10"). Compare integer tuples lexicographically. The #dfn[index tree] MUST contain the same quads as the primary tree in strictly increasing index key order. Its leaf at position `j` MUST equal `leaf_j` below, where `q` hashes the quad at `j`. Apply #rref("MRK-21") for padding and parent nodes. The index root is `root_1`.

The #dfn[issuer digest] is `iota = B(MS26TERM, enc'(t_I))` for the issuer IRI `t_I` (kind 1) of #rref("MRK-58"). The signed message MUST encode `m` in 32 bytes with PI's identifier and the other inputs from #rref("MRK-22").
```
leaf_j = P(MS26LEAF, q, P(MS26SALT, sigma, j))
id(t_I) = P(1, iota)
encF(t_I) = P(1, iota, 0)
m = P(MS26MESG, suite, sigma, n,
      P(root_0, root_1, iota), c_1, c_0, meta)
```

#note[On a conforming index, all matches for a fixed predicate are consecutive, including when restricted to one object or a permitted single-class interval (@sec-mrk-partial) #cite("ZKSPARQL-SECURITY").]

= Algorithms <sec-mrk-algorithms>

#rid("MRK-41") Processors MUST draw randomness only where and as specified. For given inputs and declared limits they MUST return exactly the prescribed result or error (#cite("VC-DATA-INTEGRITY") §4.7). A “require” step fails if its condition is false. Failure stops the algorithm and raises its named error. Transformation steps within Proof Configuration raise the Proof Configuration error. Callers propagate errors unchanged except under #rref("MRK-44") step 3.

== Instantiate Cryptosuite <sec-mrk-instantiate>

#rid("MRK-42") Processors MUST instantiate a cryptosuite from an `options` map as follows.

+ Initialize an empty `cryptosuite` structure.
+ Return it unless `options.type` is `DataIntegrityProof` and `options.cryptosuite` identifies an implemented member. That member is the #dfn[selected member].
+ Set `cryptosuite.createProof(inputDocument, proofOptions)` to raise `PROOF_GENERATION_ERROR` if `inputDocument` contains `proof`. Otherwise it returns the selected member's Create Proof result (#rref("MRK-43")) with `unsecuredDocument = inputDocument` and `options = proofOptions`. Set `cryptosuite.verifyProof` to that member's Verify Proof (#rref("MRK-44")). For an unavailable operation, install an algorithm raising `PROOF_GENERATION_ERROR` for creation or `PROOF_VERIFICATION_ERROR` for verification.
+ Return `cryptosuite`.

== Create Proof <sec-mrk-create>

#rid("MRK-43") Issuing processors run Create Proof under #rref("MRK-42"). It takes an unsecured document `unsecuredDocument` and proof options `options` as maps and returns a data integrity proof as a map. The error is `PROOF_GENERATION_ERROR` unless Transformation raises `PROOF_TRANSFORMATION_ERROR`.

+ Require `options` to satisfy #rref("MRK-39") for this member with `proofValue` omitted.
+ Select the `keyPair` identified by `options.verificationMethod`. Require possession of its private key. Require its public key `publicKey` to match the member's signature algorithm and pass #rref("MRK-3").
+ Run Proof Configuration (#rref("MRK-47")) on both maps to obtain `config`.
+ Run Transformation (#rref("MRK-45")) on both maps to obtain `quads`.
+ Require the random source to deliver a new tree salt `salt` under #rref("MRK-26").
+ Set `message` to `Hashing(quads, config, salt, publicKey)`.
+ Set `proofBytes` to `Proof Serialization(message, salt, keyPair)`.
+ Return a copy of `options` with `proofValue` set to the base58-btc multibase encoding of `proofBytes`.

#rid("MRK-26") An issuing processor MUST draw each credential's tree salt uniformly with a cryptographically secure generator and MUST use it only for that credential. Draw from all 32-byte strings for SHA-256 members or all field elements for Poseidon2 members. // privacy-claims-allow: a requirement on the random source, not a privacy or soundness claim

== Verify Proof <sec-mrk-verify>

#rid("MRK-44") Given a secured data document `securedDocument` and optional `publicKey`, a verifying processor MUST return a verification result with fields `verified` (boolean), `verifiedDocument` (map or null), `signedMessage` and `signatureValue` (byte strings or null). The error is `PROOF_VERIFICATION_ERROR`, subject to step 3.

+ Raise `PROOF_VERIFICATION_ERROR` unless `securedDocument.proof` is a single map. Call it `proof`.
+ Copy `securedDocument` without `proof` into `unsecuredDocument` and `proof` without `proofValue` into `proofOptions`.
+ Perform steps 4–11. Raise `PROOF_TRANSFORMATION_ERROR` for a Transformation error or any failure of #rref("MRK-47") step 4. For any other failure, including errors from called algorithms, return `verified` false with the other fields null.
+ Require `proof` to satisfy #rref("MRK-39") for this member and `proof.proofValue` to meet the character limit in #rref("MRK-28").
+ Decode `proof.proofValue` as base58-btc multibase. Require the decoded bytes to satisfy #rref("MRK-4") and, where applicable, #rref("MRK-5"). Split them into `signature` and `salt` according to Table 4.
+ If `publicKey` is absent or the member is ML, run Retrieve Verification Method (#cite("CID") §3.3) with `proofOptions.verificationMethod`, the relationship `assertionMethod` and the processor's dereferencing options. Require a Multikey. For ML require `publicKey` from the caller and apply #rref("MRK-65") to it and this Multikey. For the other members decode `publicKeyMultibase` into `publicKey` per Table 3.
+ Require `publicKey` to match the member's signature algorithm and pass #rref("MRK-3").
+ Run Transformation on `unsecuredDocument` and `proofOptions` to obtain `quads`.
+ Run Proof Configuration on those maps to obtain `config`.
+ Set `message` to `Hashing(quads, config, salt, publicKey)`.
+ Require `Signature Verification(member, message, signature, publicKey)` to return true. Return `verified` true, `verifiedDocument` set to `unsecuredDocument`, `signedMessage` to `message` and `signatureValue` to `signature`.

#rid("MRK-27") A verifying processor MUST complete #rref("MRK-44") steps 4, 5 and 7 before starting step 8.

#msec("sec-profile-merkle") step 2 supplies the `keyFor` key and requires `verified` true. Step 3 takes `payload` from `verifiedDocument` and uses `signedMessage` and `signatureValue`. The caller links the key to `verificationMethod` and the issuer (#msec("sec-issuer-auth")).

== Transformation <sec-mrk-transformation>

#rid("MRK-45") Processors MUST transform the maps `unsecuredDocument` and `options` into a set of canonical quads (error `PROOF_TRANSFORMATION_ERROR`).

+ Require `options.type` to be `DataIntegrityProof` and `options.cryptosuite` to name this member.
+ Require the document's `@context` to be a string array starting with `https://www.w3.org/ns/credentials/v2`. Run `toRdf` as in Convert Payload (#msec("sec-conversion") step 2) with the processor's own loader. The loader returns the processor's fixed copies of all named contexts, including indirect, scoped and imported contexts. It retrieves nothing and enforces #rref("MRK-28"). When Obtain Credential Graph invokes Verify Proof (#msec("sec-profile-merkle")), use the loader of #msec("sec-issuance-model") and require each copy's digest to match the proof method's declaration.
+ Apply Convert Payload step 3 to the document as received (#cite("VC-DATA-INTEGRITY") §2.4.3). The tag `en_US` yields null and loses data (#cite("JSON-LD11-API") §8).
+ Lowercase language tags.
+ Require every quad to satisfy #enc("ENC-2") and, where applicable, #rref("MRK-62").
+ Canonicalize with RDFC-1.0, SHA-256 and #cite("RDF-CANON") Appendix A canonical N-Quads within the limits of #rref("MRK-28").
+ Return the canonical dataset's quads.

#rid("MRK-28") Processors MUST set and enforce the following limits. If an input exceeds a limit, they MUST raise the algorithm's error, subject to #rref("MRK-44") step 3. They MUST NOT reject an input for its size if it falls within those limits.

#table(columns: (auto,1fr),
  table.header([*Enforcement point*],[*Limits*]),
  [Verify Proof step 4],[`proofValue` character count including header],
  [Transformation and \ Proof Configuration],[Number and total size of named contexts \ Number of map members and array elements in the document, or byte length for byte input \ Number of quads that conversion produces, before removing duplicates \ Canonical N-Quads byte length \ Number of Hash N-Degree Quads calls #cite("RDF-CANON") \ Total permutations tried across those calls],
)

#rid("MRK-62") For E, PS, PL and ML, #rref("MRK-45") step 5 MUST fail if any literal in the converted dataset contains `U+0000–U+0009`, `U+000B`, `U+000C`, `U+000E–U+001F`, `U+007F`, `U+FFFE` or `U+FFFF` in its lexical form. Issuing processors MUST refuse issuance if this test fails for the document or for the configuration (#rref("MRK-47") step 4). Verify Proof raises `PROOF_TRANSFORMATION_ERROR` in either case. Create Proof raises `PROOF_GENERATION_ERROR` for the configuration and `PROOF_TRANSFORMATION_ERROR` for the document alone.

#note[These exclusions preserve #cite("RDF-CANON") Appendix A canonicalization while avoiding divergent blank node labels #cite("ZKSPARQL-SECURITY").]

== Hashing <sec-mrk-hashing>

#rid("MRK-46") Processors MUST compute a 32-byte signed message from the canonical quad set `quads`, the canonical proof configuration `config`, `salt` and `publicKey` (error `PROOF_GENERATION_ERROR`).

+ Encode terms under the member's profile (#enc("ENC-3")–#enc("ENC-4")).
+ Count the quads (`n`).
+ For SHA-256 members, build the leaves under #rref("MRK-15") or #rref("MRK-16") and the root under #rref("MRK-17"). For Poseidon2 members, apply #rref("MRK-21") with `sigma = salt`. For PI, also require #rref("MRK-58"), sort the same quads by index key and derive `root_1` and `iota` under #rref("MRK-53").
+ Set `c = SHA-256(config)`. For Poseidon2 members, derive `e_key` from `publicKey`. Return the signed message defined by #rref("MRK-18") for SHA-256 members, #rref("MRK-53") for PI or #rref("MRK-22") for PS, PL and ML.

== Proof Configuration <sec-mrk-config>

#rid("MRK-47") Given the inputs of #rref("MRK-45"), processors MUST compute the canonical proof configuration by these steps (error `PROOF_GENERATION_ERROR`).

+ Copy `options` into `proofConfig`.
+ Require `proofConfig` to have exactly the fields and values specified in #rref("MRK-43") step 1.
+ Copy `unsecuredDocument.@context` into `proofConfig.@context`.
+ Apply #rref("MRK-45") steps 2–6 to `proofConfig` as the document.
+ Encode the canonical N-Quads as UTF-8 bytes `config`.
+ Require #rref("MRK-29") and #rref("MRK-30").
+ Return `config`.

#rid("MRK-29") The proof configuration MUST contain exactly one quad with the predicate `sec:cryptosuite`. Its object MUST be a literal with datatype `sec:cryptosuiteString` and the member identifier as its lexical form. The configuration MUST NOT contain the predicate `sec:proofValue`.

#rid("MRK-30") The proof configuration MUST contain exactly the #rref("MRK-29") quad and the quads below, all with the same blank node as their subject in the default graph.

#table(columns: (auto,auto,1fr),
  table.header([*Predicate*],[*Quads*],[*Object*]),
  [`rdf:type`],[Exactly one],[`sec:DataIntegrityProof`],
  [`sec:verificationMethod`],[Exactly one],[An IRI],
  [`sec:proofPurpose`],[Exactly one],[`sec:assertionMethod`],
  [`http://purl.org/dc/terms/created`],[Zero or one],[An `xsd:dateTime` literal in the `xsd:dateTimeStamp` lexical space],
)

In #rref("MRK-47"), the verification method IRI MUST equal `proofConfig.verificationMethod`. The creation quad MUST occur exactly when `proofConfig.created` occurs, with that string as its lexical form.

#note[Even with protected context terms #cite("JSON-LD11"), acceptance depends on the quads and their agreement with options #cite("ZKSPARQL-SECURITY").]

== Proof Serialization <sec-mrk-serialization>

#rid("MRK-48") Issuing processors MUST produce proof bytes from the 32-byte `message`, `salt` and `keyPair` (error `PROOF_GENERATION_ERROR`).

+ Sign `message` with `keyPair` using the member's algorithm. Require success. For Ed25519 use the pure variant #cite("RFC8032"). For ML sign the #dfn[signing input] with pure ML-DSA-44 and an empty context string #cite("FIPS204"). It consists of the #rref("MRK-22") value `suite` in 32 big-endian bytes followed by `message`. For Schnorr and hash-based signatures, read `message` as a field element. For Schnorr, sign under #sig("SIG-1") and encode under #sig("SIG-2"). For hash-based signatures, sign under #ssec("sec-sig-hbs"), #sig("SIG-5") and #rref("MRK-64") and encode under #sig("SIG-4").
+ Return the signature bytes followed by the encoded salt as in Table 4.

#rid("MRK-64") A PL issuing processor MUST sign only with keys generated under #sig("SIG-5") and MUST maintain the signer record required there. For a #dfn[provisioned key] (one received from the generating product), it MUST continue that product's record at its current value and MUST NOT reinitialize it.

== Signature Verification <sec-mrk-verification>

#rid("MRK-49") Given `member`, the byte strings `message` and `signature`, and `publicKey`, a verifying processor MUST return a boolean. Every failure returns false.

+ Return false for a message length other than 32 bytes, a signature length differing from Table 4, failed Schnorr decoding under #sig("SIG-2"), failed hash-based decoding under #sig("SIG-4") or a key that has the wrong algorithm or fails #rref("MRK-3").
+ Return the result for the member's algorithm using `publicKey`. For Ed25519 apply #enc("ENC-13") to `message` and `signature`. For Poseidon2 members, read `message` as an unsigned big-endian integer. Return false if it is at least `r`. For ML-DSA-44 run `ML-DSA.Verify` on the signing input of #rref("MRK-48") and `signature` with an empty context string #cite("FIPS204"). For Schnorr, apply #sig("SIG-1") to the field element and the decoded pair. For hash-based signatures, apply #sig("SIG-3") to the key identifier and signature-tree root `(I,T)` from the Multikey, the field element and the decoded signature.

The Check Revealed Signature Records algorithm (#msec("sec-alg-records")) supplies the record's `cryptosuite` member, `signedMessage`, `signatureValue` and the selected key.

== Whole-tree opening <sec-mrk-opening>

#rid("MRK-50") A whole-tree opening takes all `n` quads (`quads`) in tree order (primary for PI) with their term encoding components, the tree salt `salt`, the issuer's `publicKey` and either `config` or its digest `c` (#rref("MRK-52")). Poseidon2 members also take `created` (a literal or absent) and `method` (an IRI). Hidden mode adds `signature` bytes. PI can take `root_1` and `iota` together in step 3. The opening MUST perform these steps and accept only if all succeed.

+ Require `publicKey` to match the member's signature algorithm and pass #rref("MRK-3").
+ For a checked configuration, require `config` to encode canonical N-Quads satisfying #rref("MRK-29") and #rref("MRK-30"). Compute `c = SHA-256(config)`. Extract the verification method IRI and optional creation literal. For Poseidon2 require exact agreement with `method` and `created`, including absence.
+ Apply #rref("MRK-46") step 1. Derive literal keys per #enc("ENC-3")–#enc("ENC-4") or accept them in term encodings. Use supplied keys for value comparisons only after #enc("ENC-5") succeeds. Count the quads (`n`) and require `1 <= n < 2^32`. Compute quad hashes and require strict increase in the supplied order without sorting. Build the leaves and root (primary for PI) per #rref("MRK-46") step 3. For PI, either compute `root_1` and `iota` there with #rref("MRK-58") checks or take both privately under the issuer trust assumption ISW (@sec-mrk-pq).
+ For SHA-256 compute `message` by #rref("MRK-18") with `c`. For Poseidon2 use #rref("MRK-22") or #rref("MRK-53") with both halves of `c`, `publicKey`, `created` and `method`.
+ Hidden mode requires #rref("MRK-49") to return true for the member, message, signature and key. In revealed mode, make the message a public input and bind it to the revealed signature record (#msec("sec-statement") S1, #mreq("VCQ-MOD-2")). The verifier service runs Signature Verification in #msec("sec-alg-records").
+ Return `quads` for the query and `message`.

#rid("MRK-52") An opening MUST establish that `c = SHA-256(config)` for a proof configuration satisfying #rref("MRK-29") and #rref("MRK-30"). The method specification MUST identify which procedure it uses.

- For a checked configuration, apply #rref("MRK-50") step 2.
- For an #dfn[issuer-attested configuration] (Poseidon2 only), the opening takes `c`, `created` and `method` as inputs. The method specification MUST require the holder service to obtain `verified = true` from Verify Proof before opening. It MUST state that the verifier trusts the issuer to sign only through a conforming issuing processor.

When #mreq("VCQ-CHK-7") or #mreq("VCQ-CHK-8") needs the creation instant, the computation MUST read the authenticated literal from `config` or the attested `created` entering `meta`. It MUST derive the key under #enc("ENC-5") and refuse the credential if a supplied key differs. For a missing literal or a key class other than `0x03`, the method MUST refuse the credential in `Order` (credential indices) or `Derive` (secured views) per #msec("sec-operations") Table 7. Such credentials fall outside the completeness premises of #mreq("VCQ-STM-2").

#rid("MRK-63") For E, PS, PL and ML, an opening with a checked configuration MUST refuse when a literal in `quads` or `config` contains a #rref("MRK-62") code point in its lexical form. Test the term encodings entering leaves and decode N-Quads escapes before testing `config`.

#note[Given collision resistance, unforgeability, proof soundness (@sec-mrk-security) and hidden-mode signature access (#mreq("VCQ-MTH-5")), the message binds the returned quads, keys, count, configuration digest and applicable metadata, with unchecked facts resting on the issuer #cite("ZKSPARQL-SECURITY").]

#rid("MRK-32") The computation MUST form the credential graph solely from returned quads, applying Convert Payload (#msec("sec-conversion") steps 4–6) and #msec("sec-input") Definition 1. After a whole-tree opening, apply those steps to all quads. When PI paths or ranges return part or none of the graph, steps 4–5 for the whole graph rely on the issuer's compliance with #rref("MRK-58") and Transformation steps 4–5. In that case step 6 uses the issuer identity `P(1, iota)` (#rref("MRK-53"), #rref("MRK-56")).

#rid("MRK-33") For each term in an opened quad, the computation MUST derive all values it uses from that term's encoding in the leaf. These include kind, term hash, term identity, comparison key, datatype identifier and language identifier.

#rid("MRK-34") In every opening the computation MUST keep group 1 private. The signature mode governs groups 2 and 3.

#table(columns: (auto,1fr,1fr),
  table.header([*Group*],[*Values*],[*Treatment*]),
  [1],[Tree and leaf salts, quad hashes, leaves, Merkle paths (@sec-mrk-partial), all credential tree roots, `n`, path and range positions read, run length, `iota`, canonical proof configuration, term encodings and comparison keys],[Use only private inputs or private intermediates. Encodings and keys are exempt for terms in results or method public inputs.],
  [2],[Message and signature bytes, including PL leaf index and signature-tree path],[Hidden mode keeps these with the holder (#mreq("VCQ-MOD-1")). Revealed mode releases them in the record (#mreq("VCQ-PRE-5")) or in the whole credential (#mreq("VCQ-MOD-2")).],
  [3],[Public key (including PL key identifier and signature-tree root), `c` and its halves, creation time and verification method],[In hidden mode the method decides which values to release under #mreq("VCQ-MOD-1"). Records release the verification method (#mreq("VCQ-PRE-5")) and, under open issuers, the public key (#mreq("VCQ-PRE-6")). A whole credential in the method proof (#mreq("VCQ-MOD-2")) also releases `c` and the creation time.],
)

In revealed mode with records the holder keeps all remaining issuer proof values, including the salt and `created` (#mreq("VCQ-PRE-7")).

#rid("MRK-51") For each offered mode the method specification MUST classify each value in groups 2 and 3 as private, a public input, bound to a public input by a digest the verifier computes, or public and separately checked by the verifier service. It MUST identify each public value's source for the verifier.

#rid("MRK-35") The #dfn[content value] is `n` followed by increasing quad hashes. For #mreq("VCQ-DAT-5") the computation MUST reject duplicate pairs of issuer and content value (directly or by digest) or admit at most one credential per issuer. The method specification MUST restrict presentations to one member or define cross-member comparison.

#note[Within a member, this value identifies canonical quads independently of salt and configuration under collision resistance (@sec-mrk-security) #cite("ZKSPARQL-SECURITY").]

#rid("MRK-36") When a method derives credential order from values defined here and makes the order or a dependent value public, the computation MUST derive the order from values that depend on the tree salt, such as signed messages.

== Path and range openings <sec-mrk-partial>

The tree depth `D` is the smallest nonnegative integer with `2^D >= n`. A #dfn[Merkle path] lists sibling digests `h_0 … h_(D-1)` from leaf level zero toward the root.

#rid("MRK-54") A PI path opening takes the tree (primary or index), `sigma`, `n`, position `i`, a quad with each term's encoding components and a Merkle path. It MUST perform these steps and accept only if all succeed.

+ Require integers `0 <= i < n < 2^32` and path length `D`.
+ Compute `q` per #rref("MRK-21") and `v = P(MS26LEAF, q, P(MS26SALT, sigma, i))`.
+ For `k = 0 … D-1` read bit `k` of `i`, least significant first. If the bit is zero, set `v = P(MS26NODE, v, h_k)`. If it is one, set `v = P(MS26NODE, h_k, v)`.
+ Return the candidate root `v` and the quad for use only under #rref("MRK-56").

The pair `(κ,h)` can replace the encoding components only for an IRI or blank node `t` in `s`, `p` or `g`. With `h = B(MS26TERM, enc'(t))`, the identity is `P(κ,h)` and the term hash is `P(κ,h,0)`. For the default-graph marker the opening MUST use the fixed value of #enc("ENC-10"). Before reading or returning another value of a term supplied as a pair, the computation MUST obtain the components and require their inner digest to equal `h`. If it cannot supply them, it MUST refuse any query reading that value.

#rid("MRK-55") A PI range opening takes `sigma`, `n`, a #dfn[selector], a start `a` and a length `l`. The selector fixes leading index components and can bound the second.

#table(columns: (auto,1fr),
  table.header([*Selector*],[*Leading index components*]),
  [Predicate],[Fix `id(p)`],
  [Predicate with interval],[Fix `id(p)`, bound `k(o)`],
  [Predicate and object],[Fix `id(p), k(o), id(o)`],
  [Predicate, object and subject],[Fix `id(p), k(o), id(o), id(s)`],
)

The computation MUST require each fixed identity, fixed object key and bound key to equal the value derived from the corresponding triple-pattern or filter constant (#enc("ENC-10") or #cite("ZK-TERM-ENCODINGS") Table 3, extended profile, #cite("XMLSCHEMA11-2") timezone grammar). It MUST then form the following endpoints.

Each interval `J` has key class $κ_J$, either `0x01` (decimals and integers) or `0x08` (dates without a timezone). The constants `t_min` and `t_max`, when present, have that class. The inclusive integer bounds are `l_J` and `u_J`. A strict bound can place one of them one unit outside the class's key range.

#table(columns: (auto,auto,auto,auto),
  table.header([*Endpoint*],[*Inclusive bound*],[*Strict bound*],[*Absent*]),
  [Lower `l_J`],[`>= t_min` gives `k(t_min)`],[`> t_min` gives `k(t_min)+1`],[$κ_J dot 2^240$],
  [Upper `u_J`],[`<= t_max` gives `k(t_max)`],[`< t_max` gives `k(t_max)-1`],[$(κ_J + 1) dot 2^240 - 1$],
)

Compare the quad's index key components with the selector's fixed components as integers, in order. Classify the quad by the first applicable row, even for empty intervals (`l_J > u_J`).

#table(columns: (1fr,auto),
  table.header([*Condition*],[*Position*]),
  [The first component that differs is smaller in the quad.],[Below],
  [The first component that differs is greater in the quad.],[Above],
  [Interval with `k(o) < l_J`],[Below],
  [Interval with `k(o) > u_J`],[Above],
  [Otherwise],[Inside],
)

Before enumeration, the opening MUST require integers `1 <= n < 2^32`, `a,l >= 0` and `a+l <= n`. The run spans positions `a … a+l-1`. The #dfn[positions read] are `max(a-1,0)` through `min(a+l,n-1)` inclusive, each with its quad and path.

A computation with fixed capacity MUST verify the quad and path at every position read, including neighbours, and pad only outside those positions. A method specification limiting range size MUST say whether the limit counts the run or all positions read. A run limit MUST allow up to two additional neighbour quads and their paths.

The opening MUST perform these six steps and accept only if all succeed.

+ Apply #rref("MRK-54") in the index tree at every position read with the given `sigma` and `n`. Require all paths to yield the same root.
+ Require strictly increasing index keys across all positions read in order.
+ Require every quad in the run to be inside.
+ If `a>0`, require the quad at `a-1` to be below.
+ If `a+l<n`, require the quad at `a+l` to be above.
+ Return the candidate root and the run (empty if `l=0`) for use only under #rref("MRK-56"). Use neighbours solely for checks.

For a fixed object or interval, every literal object key read in steps 2–5, including any neighbour's key, MUST pass #enc("ENC-5"). The computation MUST refuse if any check is impossible. The method specification MUST list uncheckable literals. A predicate-only selector uses the key covered by the quad hash.

A #dfn[scan] matches one triple pattern against the input dataset (#msec("sec-input") Definition 1) and yields variable bindings per match. A #dfn[reader] is a query operation that uses these bindings.

#rid("MRK-56") Before using a quad, run or issuer digest from PI path or range openings, the computation MUST meet these conditions, even for a single path or range, an empty run or no paths.

+ Use one `sigma` and one `n` throughout. Require `1 <= n < 2^32` even when both roots are private inputs. Require all openings of each tree to return the same root. Take each unopened root as a private input.
+ Take the issuer digest `iota` as a private input and derive the issuer's term identity and term hash from it. Apply #rref("MRK-50") step 1 and #rref("MRK-52"). Compute the #rref("MRK-53") message from the common `sigma` and `n`, both roots, `iota` and the remaining #rref("MRK-50") inputs. Apply #rref("MRK-50") step 5.
+ The returned quads are those from standalone paths and range runs. Fix selector components only to terms fixed in those positions by the scan's triple pattern. Use an interval only if every contributing solution satisfies the object bound and no other use of the scan needs excluded mappings. One sufficient case uses a filter as the scan's sole reader. The filter imposes one object bound or conjoined lower and upper bounds, and the computation reapplies it to the run's rows.

For scans that can read verified-issuer triples in `vcq:verifiedIssuers` or under `GRAPH ?g`, the method builds the required part of #msec("sec-input") Definition 1. It derives those triples from authenticated issuer digests.

The method specification MUST show that the returned quads and verified-issuer triples determine the answer (#mreq("VCQ-DAT-4")), that Convert Payload steps 4–6 hold and that every required credential check holds over the whole graph (#mreq("VCQ-CHK-2")). It MUST state how the method meets #rref("MRK-35"), either by reading every quad hash against `root_0` or by admitting at most one credential per issuer.

#note[Under the assumptions of @sec-mrk-opening, an authenticated path establishes membership in its tree, with the verifier relying on the issuer for the count and on ISW for the index #cite("ZKSPARQL-SECURITY"). Under MA4 (@sec-mrk-assumptions) and the scan restrictions, the run covers every required credential match, with verified-issuer triples supplied separately #cite("ZKSPARQL-SECURITY").]

= Security Considerations <sec-mrk-security>

This section is non-normative. Collision resistance and unforgeability (EUF-CMA) follow #msec("sec-premises"). Method proof #dfn[soundness] bounds the probability of accepting a false statement.

== What a verified issuer proof establishes <sec-mrk-sec-established>

Under unforgeability, successful verification establishes that a key holder signed the recomputed message. #msec("sec-issuer-auth") and #msec("sec-credential-checks") govern issuer acceptance, status and validity #cite("ZKSPARQL-SECURITY").

With a fixed construction, salt and count, different leaf rows can share a root only through a hash collision #cite("ZKSPARQL-SECURITY").

== Security by member, classical and quantum <sec-mrk-pq>

Table 5 rates cryptosuites against classical (C) and quantum (Q) adversaries (#msec("sec-adversaries")). Proof systems add method-specific premises. Implications from primitives are assumed (#mreq("VCQ-MTH-6")) unless proved or direct consequences of an algorithm. MA5 applies to every Q cell.

#msec("sec-premises") defines CR-SHA256, CR-P2 (#enc("ENC-9") `P`), MLD, RF-SHA256 and RF-P2. DLE assumes Ed25519 unforgeability under DL-Ed25519 with a SHA-512 random oracle. DLB (Schnorr) and HBP (hash-based) follow #ssec("sec-sig-premises"). Under ISW the verifier trusts the issuer for index order, identical quad sets and #rref("MRK-58"). KCS requires method soundness against the column's adversary and enforcement of #enc("ENC-5").

Shor defeats Ed25519 and Baby Jubjub authentication, including PI issuer attestation #cite("SHOR") #cite("ZKSPARQL-SECURITY"). The `≈` figures estimate quantum search work for a uniform salt alone, assuming independent tests per guess #cite("GROVER") #cite("ZKSPARQL-SECURITY").

The word after `−` names the cause of failure. Equality links repeated releases of the same message or signature. A trailing `↓` applies to the whole cell.

*Table 5. Member properties*
#table(columns: (auto,1fr,auto,1fr,1fr),
  table.header([`+X`],[`by`],[`−`],[`↓`],[`—`]),
  [Holds under X],[Direct consequence],[Failure],[Holds at the generic quantum bound (MA5)],[No range opening],
)

Issuer authenticity requires unforgeability for honestly generated keys (MA1 for E and ES, MA2 for PL, #rref("MRK-65") for ML). Content binding fixes `n`, the ordered quads and the configuration digest for one signed message. For Poseidon2 members, CR-SHA256 covers the configuration. Message separation applies to Hashing and openings (@sec-mrk-sec-domains). Key agreement means that after Verify Proof accepts, each comparison key matches its literal under the member's #enc("ENC-3")–#enc("ENC-4") reading. Range completeness requires exactly the inside quads (@sec-mrk-partial).

#[
#set text(size: 8pt)
#set table(columns: (1.9fr,1fr,1fr,1fr,1fr,1fr,1fr),inset: 2pt)
#table(
  table.header([*Property*],[*E C*],[*E Q*],[*ES C*],[*ES Q*],[*PS C*],[*PS Q*]),
  [Issuer authenticity, honest keys],[+DLE],[−Shor],[+DLE],[−Shor],[+DLB],[−Shor],
  [Binding (MA4)],[+CR-SHA256],[+CR-SHA256↓],[+CR-SHA256],[+CR-SHA256↓],[+CR-P2 & CR-SHA256],[+CR-P2 & CR-SHA256↓],
  [Message separation (MA4)],[+CR-SHA256],[+CR-SHA256↓],[+CR-SHA256],[+CR-SHA256↓],[+CR-P2],[+CR-P2↓],
  [Key separation by algorithm],table.cell(colspan: 6)[by #rref("MRK-49")],
  [Quad hiding given the message without the salt (MA3), equality visible],[+RF-SHA256],[+RF-SHA256 ≈`2^128`],[+RF-SHA256],[+RF-SHA256 ≈`2^128`],[+RF-P2],[+RF-P2 ≈`2^127`],
  [Unlinkability on message or signature release],[−equality],[−equality],[−equality],[−equality],[−equality],[−equality],
  [Range completeness (MA4)],[—],[—],[—],[—],[—],[—],
  [Key agreement (MA4)],[+CR-SHA256],[+CR-SHA256↓],[+CR-SHA256],[+CR-SHA256↓],[+CR-P2],[+CR-P2↓],
  [Strict checked key],[+KCS],[+KCS],[+KCS],[+KCS],[+KCS],[+KCS],
)
#table(
  table.header([*Property*],[*PI C*],[*PI Q*],[*PL C*],[*PL Q*],[*ML C*],[*ML Q*]),
  [Issuer authenticity, honest keys],[+DLB],[−Shor],[+HBP],[+HBP↓],[+MLD & CR-P2],[+MLD & CR-P2↓],
  [Binding (MA4)],[+CR-P2 & CR-SHA256],[+CR-P2 & CR-SHA256↓],[+CR-P2 & CR-SHA256],[+CR-P2 & CR-SHA256↓],[+CR-P2 & CR-SHA256],[+CR-P2 & CR-SHA256↓],
  [Message separation (MA4)],[+CR-P2],[+CR-P2↓],[+CR-P2],[+CR-P2↓],[+CR-P2],[+CR-P2↓],
  [Key separation by algorithm],table.cell(colspan: 6)[by #rref("MRK-49")],
  [Quad hiding given the message without the salt (MA3), equality visible],[+RF-P2],[+RF-P2 ≈`2^127`],[+RF-P2],[+RF-P2 ≈`2^127`],[+RF-P2],[+RF-P2 ≈`2^127`],
  [Unlinkability on message or signature release],[−equality],[−equality],[−equality and reservation order],[−equality and reservation order],[−equality],[−equality],
  [Range completeness (MA4)],[+CR-P2 & DLB & ISW],[−Shor for attestation, +CR-P2↓ for a correct index],[—],[—],[—],[—],
  [Key agreement (MA4)],[+CR-P2],[+CR-P2↓],[+CR-P2],[+CR-P2↓],[+CR-P2],[+CR-P2↓],
  [Strict checked key],[+KCS],[+KCS],[+KCS],[+KCS],[+KCS],[+KCS],
)
]

The method specification states the assurance for enforcing #enc("ENC-5"). #enc("ENC-6") and #enc("ENC-7") determine when checked keys decide a comparison #cite("ZKSPARQL-SECURITY").

== Stated assumptions <sec-mrk-assumptions>

MA1–MA5 lack cited proofs. A conditional proof could show only that the primitives imply a property.

#table(columns: (auto,1fr),
  [*MA1*],[DLE's SHA-512 random oracle applies and #enc("ENC-13") acceptance falls among the variants in #cite("BCJZ-2021").],
  [*MA2*],[DPI (#ssec("sec-sig-premises")) holds for keys generated under #sig("SIG-5") and covers every `P` input of a Table 2 member.],
  [*MA3*],[The signed message hides quads under RF-SHA256 or RF-P2 given a secret uniform tree salt. No hiding bound is cited.],
  [*MA4*],[The collision premises in Table 5 imply binding, message separation and key agreement. CR-P2 and #rref("MRK-55") path, order and boundary checks give PI completeness on a correctly ordered index of identical quads. Verifiers additionally need DLB and ISW.],
  [*MA5*],[Quantum attacks on these primitives do no better than the generic bounds in #cite("ZKSPARQL-SECURITY") (#section("ZKSPARQL-SECURITY", "sec-sec-hash", bare: true)).],
)

== Separation of members and of hash inputs <sec-mrk-sec-domains>

For members that share a hash, collision resistance separates recomputed messages by identifier even across shared quad hashes, nodes or primary trees #cite("ZKSPARQL-SECURITY").

== Tree salt <sec-mrk-sec-salt>

Recipients with the salt and other message inputs can test guessed quads, and reproducible test salts fall outside #rref("MRK-26") #cite("ZKSPARQL-SECURITY").

== Resource exhaustion <sec-mrk-sec-limits>

Early proof and key checks (#rref("MRK-27")) avoid unnecessary canonicalization, and #rref("MRK-28") limits its cost #cite("ZKSPARQL-SECURITY").

== Maturity <sec-mrk-sec-maturity>

Published standards cover Ed25519, SHA-256, HMAC and ML-DSA-44. `B` and both Poseidon2 signatures are defined only in drafts of this set (#cite("ZK-TERM-ENCODINGS"), #cite("ZK-SIGNATURE-ALGORITHMS")).

= Privacy Considerations <sec-mrk-privacy>

This section is non-normative.

== What a verifier receives <sec-mrk-priv-receives>

Both modes release the query result (possibly terms or counts) and the dataset commitment. Openings expose the public inputs declared under #rref("MRK-51") and, in revealed mode, signature records (#mreq("VCQ-PRE-5")). Under open issuers, the holder also discloses each issuer’s IRI and controller with its key (#mreq("VCQ-PRE-6")). A method sending whole credentials reveals the issuer proof including the tree salt (#mreq("VCQ-MOD-3")).

== Values that confirm guesses <sec-mrk-priv-holder>

Quad hashes and original SHA-256 roots permit content guesses, and released configuration digests can confirm guessed verification methods and creation times #cite("ZKSPARQL-SECURITY").

== Correlation <sec-mrk-priv-correlation>

Reusing an issuer proof in revealed mode links presentations across services and, with issuer cooperation, to issuance (#mreq("VCQ-MTH-11")) #cite("ZKSPARQL-SECURITY").

In revealed mode, a PL leaf index orders a key's reservations and shows that lower positions, signed or skipped, are closed to new reservations without revealing how many signatures finished or in what order #cite("ZKSPARQL-SECURITY").

== Parts of a credential <sec-mrk-priv-parts>

Methods whose public sizes reflect tree depth or the number of positions read declare that disclosure under #mreq("VCQ-MTH-5") #cite("ZKSPARQL-SECURITY").

#counter(heading).update(0)
#set heading(supplement: none, numbering: (..nums) => if nums.pos().len() == 1 {
  "Appendix " + numbering("A", ..nums)
} else { numbering("A.1", ..nums) })

= Test vectors <sec-mrk-vectors>

This section is non-normative.

These Hashing vectors use hexadecimal digests. Join wrapped signatures and `proofValue` without breaks. The public key for verifying both Ed25519 signatures comes from #cite("RFC8032") §7.1 TEST 1. The second line gives its Multikey encoding (Table 3). Base58-btc encodes `00 00 01` as `z112`.

#show raw.where(block: true): set text(size: 8.5pt)
#show raw.where(block: true): set block(breakable: false)
```
d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a
z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw
```

== Original SHA-256 profile <sec-mrk-vec-sha>

E uses two quads and 32-byte strings of `0x07` for the salt and `0x09` for the substitute digest `c`. The hash covers the first quad and the root covers both. The last two lines form `proofValue`.

```
_:c14n0 <http://ex/balance> "1250.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:vc:1> <http://ex/name> "Alice"@en .
Quad hash
8c4a491021d82e07c77c748df8c123d9721163cb8da614c7d21a4aef901c1146
Root
311072a0f565868c243e392ea085e4c2fe752b39751e0707bcd7e42c78683682
Signed message
d79eb8afe1cbb6c7c146089a2522aa54a6a875176585d135a39d129d50be81a8
Ed25519 signature
82f02d82b9845d064bae00df4668950cc03007af33ca6e9970ea0f5514b62eca
4af505ea8ada76d779bcfc7fa06dcafd997be37abedb75ff6a5ea2ef0bf33501
zn75wbUCpUDjHW9DZ7oNVpDhnFvsfTYbGnoHDKa5DinfiAjT3J9GcGWcDfuCFP2YwZ
vtMeAxpKsF4MVU2wuxq82uq9j9eghmmBKsx4QjRzW42BXRxQhQ7wECxyWy3BUSBgza
```

== Salted SHA-256 profile <sec-mrk-vec-salted>

ES uses these three quads in hash order with 32 salt bytes of `0x07`.

```
<urn:s> <urn:p> "2000-02-29"^^<http://www.w3.org/2001/XMLSchema#date> .
<urn:s> <urn:p> "café"@fr .
<urn:s> <urn:p> "+0255"^^<http://www.w3.org/2001/XMLSchema#unsignedByte> <urn:g> .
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

In this vector `c` is SHA-256 of the first line below as UTF-8 including its final line feed. The untyped identifier violates #rref("MRK-29"). The IRI subject and missing quads violate #rref("MRK-30").

```
<urn:p> <https://w3id.org/security#cryptosuite> "eddsa-sha256-merkle-salted-2026" .
SHA-256 of the line
e288615f086849a7af1ccf66fa6c282e66d6fa5230d34713ad98505e7a21cd19
Signed message
7ada8086e99b1c2fabeffd699576cde588612b558f875b6eb707965f1f31e326
Ed25519 signature
e9306fc81e70d844b766670b7b213ced2ee477eea991a04f45bcc704b47d28fc
191f5756e91f0db8f9d1b3030136d3d2dc7abf9208cee6ae2086802a6f8da600
```

== Poseidon2 profile <sec-mrk-vec-poseidon>

PS uses only the decimal quad from @sec-mrk-vec-sha, `sigma = 7`, `n = 1`, 32 bytes of `0x09` for `c`, and `meta = 0`.

```
Suite value
0x28bc522d9aa85e85e67d0a3b45124f91251266934bd325a9aa440043e74f16ff
Quad hash
0x18b29490f68c4af6b3b2d96e0824344927f4f541e6dec5bb2802f3e288c5c1a2
Root
0x0a6bb130a5e4691b0f13a1abe83604e81f62a55e3c0f91ef15c859dee31c83ff
Signed message
0x11d3772b6e07a2d71fb63ccef479fc94c43e6c8837cf7e387737043504aed322
```

== Indexed Poseidon2 member <sec-mrk-vec-indexed>

PI uses the issuer `<urn:I>`, `n = 5` and the other scalar inputs from @sec-mrk-vec-poseidon (#rref("MRK-53"), #rref("MRK-58"), extended #enc("ENC-10")). The first two components determine index order. The 31-byte keys distinguish positions 1 and 2. IRI objects have key zero.

#[
#show raw.where(block: true): set text(size: 6pt)
```
<urn:vc:1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:s> <urn:p> "18"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:s> <urn:p> "19"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:vc:1> <https://www.w3.org/2018/credentials#issuer> <urn:I> .
<urn:vc:1> <https://www.w3.org/2018/credentials#credentialSubject> <urn:s> .
Index key at positions 0 to 4: id(p), then k(o)
0x0ddc8aaca054f528a636a368070df3b8f242ee3a45d8ae1f6298ed7efc0ab3e0
  0
0x1891a27e325d279386a710d8bda3b8ef53c6453f8d8657662f6fd631a19c403d
  0180000000000000000000000000000000000000000000f9ccd8a1c5080000
0x1891a27e325d279386a710d8bda3b8ef53c6453f8d8657662f6fd631a19c403d
  018000000000000000000000000000000000000000000107ad8f556c6c0000
0x23ee37548d6dae7c1fb1f94bad62ae8cd0bafa375c37224f8786515d1ac3aece
  0
0x2b7f414db1dc5e7b649022fd83c7e88d8b404a4e2045a858219084477ec25efe
  0
```
]

In primary tree order, the index positions are `2, 1, 0, 3, 4`.

```
Quad hashes in the order of the primary tree
0x0e227d5d18f1cb7063df4244889ca1aff07fc6a77d050fa721b8790592ae1569
0x0fe7f0e402139df68cf5ada594b208d40ea67c743854f19ecd102dd99d785cbb
0x179c0fb5536f53374393a16a907c1d44085872d1339105730b9f3c9654efba73
0x1c70999d0ec94bcdf9f7c5ffbf4e4b0585abe8637a05e8c468f0d4e69c682ccf
0x255061784da2ff7f7a9b011564dac7b925f314b341f191109f45e269347b768c
Suite value
0x2649621dd24dd49c1e8131166b5457bb5d46ec7285b38c44c199936ad9c705c6
Primary root root_0
0x260ce120da40bfdf459d87d8a058e230f33835864873f7a193caed1ee16408ce
Index root root_1
0x22f9907073044a9a21379806da00e73c24890f070593077d2ec7964e62150b1c
Issuer digest iota
0x2219d74fedea3a482097f08123b4ce5c35fa98aa4107cfc4f356c637416fd1b3
P(root_0, root_1, iota)
0x1614cf4029051112ee55cb235a5b5eb114117b0da173d713cc5d1ddda322ba73
Signed message
0x0ef9e6b00ac052aeb6646aca7956da5996056a639f58ca7a24630b87d3124c99
```

== ML-DSA-44 member <sec-mrk-vec-mldsa>

ML uses the quad, the root and the scalar inputs `sigma`, `n` and `c` from @sec-mrk-vec-poseidon, no creation time and the verification method `<urn:method>`. FIPS 204 `ML-DSA.KeyGen_internal` derives the key pair from a seed of 32 bytes `0x03`. The key word `P(suite, key digest, 0)` represents the key in a hashed issuer set. The signature is deterministic.

```
SHA-256 of the raw key
df5b5f45decfb203862a372b2fe7047bdbfdd7c54b39e8bff3f4b5442795f54b
Key digest
0x06f2222eb8a3f1150e4cb75df0055a216c592a9efacaf88db4fcf0813e13c239
Multikey
f8480c00106f2222eb8a3f1150e4cb75df0055a216c592a9efacaf88db4fcf0813e13c239
Key word
0x27a56aa10a391655331279a7bcc9216ec7cdaa047265479169c72e98814d4507
e_key
0x27fa94e704177a7cff11ce35396429d80cb426938b2a26bfbc72ea936045b351
meta
0x24f55c369f64caec2dda1032faad978c976825cdc331efeeefa9099ebf095271
Suite value
0x014c6aa019c5d582591c35f6dea8fd8d11e2b1f7c84bf12da4e6f8300e711a6c
Signed message
0x1fcfc1a156763dee88ebcb28f6e10c3ef0c2cf769e85abc3f4d3979b5ef97d7d
Signing input
014c6aa019c5d582591c35f6dea8fd8d11e2b1f7c84bf12da4e6f8300e711a6c
1fcfc1a156763dee88ebcb28f6e10c3ef0c2cf769e85abc3f4d3979b5ef97d7d
SHA-256 of the signature
3acf0973d5309864289c4e8882d2bf45cfe946156d4eb7b0a3af13cc4ccfad75
```

== Vector index <sec-mrk-vec-index>

#block(sticky: true)[*Table 6. Component vectors*]
#table(columns: (auto,1fr,1.7fr),
  table.header([*Vector*],[*Operation*],[*Coverage*]),
  [A.1],[E Hashing, #rref("MRK-48"), final #rref("MRK-43") step],[Two quads, first hash, root, message, Ed25519 signature, `proofValue`],
  [A.2],[ES Hashing, #rref("MRK-48")],[Three quads, hashes, leaf salt, leaves, root, message, Ed25519 signature],
  [A.3],[PS Hashing],[One quad, suite, hash, root, message (#esec("sec-enc-vec-poseidon"))],
  [A.4],[PI Hashing (#rref("MRK-53"), #enc("ENC-10"))],[Five quads, index order and leading keys, primary-ordered hashes, suite, roots, issuer digest, message],
  [A.5],[ML Hashing (#rref("MRK-22"), #rref("MRK-65")), #rref("MRK-48")],[One quad, key digest, Multikey, `meta`, message, signing input, digest of the deterministic signature],
)

At #link("https://w3id.org/sparq/vcq/vectors/"), `zk-merkle-cryptosuite-appendix-a.json` indexes vectors by requirement and `index.json` lists files and set statuses. #cite("ZKSPARQL-IMPL") supplies sparq test files and the plan for complete credential vectors.

= Implementation status <sec-mrk-status>

This section is non-normative.

Unprefixed vectors appear in @sec-mrk-vectors. In #esec("sec-enc-vectors"), ENC A.1 (#esec("sec-enc-vec-poseidon", bare: true)) gives the zero-state permutation `pi` and default-graph term hash. ENC A.2 (#esec("sec-enc-vec-keys", bare: true)) gives comparison keys for all members. #cite("ZKSPARQL-IMPL") numbers the planned cases and reports #link("../zksparql-implementation-report/#impl-mrk-status")[implementation status inside and outside the registry]. The Schnorr encoding and verification tests in case 4 apply to PS and PI (#ssec("sec-sig-vectors")).

*Table 7. Vectors and planned cases*
#table(columns: (auto,1fr,auto),
  table.header([*Member*],[*Vectors*],[*Planned cases*]),
  [E],[A.1, ENC A.2],[1–4, 6, 8],
  [ES],[A.2, ENC A.2],[1–4, 6],
  [PS],[A.3, ENC A.1, ENC A.2],[1–4, 6, 8],
  [ML],[A.5, ENC A.1, ENC A.2],[1–3, 6, 8],
  [PL],[ENC A.1, ENC A.2],[1–3, 6–8],
  [PI],[A.4, ENC A.1, ENC A.2],[1–6],
)

= Requirement index <sec-mrk-req-index>

For shared requirements, D covers form, I covers construction, V and O cover their respective checks and M covers declarations. Encoding and signature rules apply by role, including #enc("ENC-12") and #sig("SIG-6") under #rref("MRK-3").

For opening inputs, the checks in #rref("MRK-50"), #rref("MRK-52") or #rref("MRK-56") satisfy the corresponding value definitions. Path and range openings meet #rref("MRK-21") and #rref("MRK-53") by applying the quad hash, leaf salt, leaf and node formulas at each position read (#rref("MRK-54"), #rref("MRK-55")). For O, #rref("MRK-29") and #rref("MRK-30") apply to checked configurations.

The earlier index retired `MRK-6`, `MRK-24`, `MRK-25`, `MRK-37` and `MRK-38` without individual reasons. They remain reserved to preserve citations.

Table 8 gives each moved requirement's destination in #cite("ZK-TERM-ENCODINGS") (ENC) or #cite("ZK-SIGNATURE-ALGORITHMS") (SIG). Each retains its local anchor and binding classes.

*Table 8. Requirements, destinations and binding classes*
#[
#set text(size: 9pt)
#table(columns: (auto,1fr,auto,auto,1fr,auto), inset: 3pt,
  table.header([*ID*],[*Section or target*],[*Classes*],[*ID*],[*Section or target*],[*Classes*]),
  [#rref("MRK-1")],[@sec-mrk-conformance],[All], [#rref("MRK-32")],[@sec-mrk-opening],[O],
  [#rref("MRK-2")],[@sec-mrk-members],[I, V], [#rref("MRK-33")],[@sec-mrk-opening],[O],
  [#rref("MRK-3")],[@sec-mrk-vm],[I, V, O], [#rref("MRK-34")],[@sec-mrk-opening],[O],
  [#rref("MRK-4")],[@sec-mrk-proof],[D, V], [#rref("MRK-35")],[@sec-mrk-opening],[O, M],
  [#rref("MRK-5")],[@sec-mrk-proof],[D, V], [#rref("MRK-36")],[@sec-mrk-opening],[O],
  [#moved("MRK-7")],[#enc("ENC-1")],[I, V, O], [#rref("MRK-39")],[@sec-mrk-proof],[D, I, V],
  [#moved("MRK-8")],[#enc("ENC-2")],[I, V], [#moved("MRK-40")],[#sig("SIG-2")],[D, I, V, O],
  [#moved("MRK-9")],[#enc("ENC-5")],[O, M], [#rref("MRK-41")],[@sec-mrk-algorithms],[I, V],
  [#moved("MRK-10")],[#enc("ENC-3")],[I, V, O], [#rref("MRK-42")],[@sec-mrk-instantiate],[I, V],
  [#moved("MRK-11")],[#enc("ENC-4")],[I, V, O], [#rref("MRK-43")],[@sec-mrk-create],[I],
  [#moved("MRK-12")],[#enc("ENC-6")],[O], [#rref("MRK-44")],[@sec-mrk-verify],[V],
  [#moved("MRK-13")],[#enc("ENC-7")],[O, M], [#rref("MRK-45")],[@sec-mrk-transformation],[I, V],
  [#moved("MRK-14")],[#enc("ENC-8")],[O], [#rref("MRK-46")],[@sec-mrk-hashing],[I, V],
  [#rref("MRK-15")],[@sec-mrk-sha],[I, V, O], [#rref("MRK-47")],[@sec-mrk-config],[I, V],
  [#rref("MRK-16")],[@sec-mrk-sha],[I, V, O], [#rref("MRK-48")],[@sec-mrk-serialization],[I],
  [#rref("MRK-17")],[@sec-mrk-sha],[I, V, O], [#rref("MRK-49")],[@sec-mrk-verification],[V],
  [#rref("MRK-18")],[@sec-mrk-sha],[I, V, O], [#rref("MRK-50")],[@sec-mrk-opening],[O],
  [#moved("MRK-19")],[#enc("ENC-9")],[I, V, O], [#rref("MRK-51")],[@sec-mrk-opening],[M],
  [#moved("MRK-20")],[#enc("ENC-10")],[I, V, O], [#rref("MRK-52")],[@sec-mrk-opening],[O, M],
  [#rref("MRK-21")],[@sec-mrk-poseidon],[I, V, O], [#rref("MRK-53")],[@sec-mrk-index],[I, V, O],
  [#rref("MRK-22")],[@sec-mrk-poseidon],[I, V, O], [#rref("MRK-54")],[@sec-mrk-partial],[O],
  [#moved("MRK-23")],[#sig("SIG-1")],[I, V, O], [#rref("MRK-55")],[@sec-mrk-partial],[O, M],
  [#rref("MRK-26")],[@sec-mrk-create],[I], [#rref("MRK-56")],[@sec-mrk-partial],[O, M],
  [#rref("MRK-27")],[@sec-mrk-verify],[V], [#rref("MRK-57")],[@sec-mrk-members],[S],
  [#rref("MRK-28")],[@sec-mrk-transformation],[I, V], [#rref("MRK-58")],[@sec-mrk-index],[I, V],
  [#rref("MRK-29")],[@sec-mrk-config],[I, V, O], [#moved("MRK-59")],[#sig("SIG-3")],[V, O],
  [#rref("MRK-30")],[@sec-mrk-config],[I, V, O], [#moved("MRK-60")],[#sig("SIG-4")],[D, I, V, O],
  [#moved("MRK-31")],[#enc("ENC-13")],[V, O], [#moved("MRK-61")],[#sig("SIG-5")],[I],
  [#rref("MRK-62")],[@sec-mrk-transformation],[I, V], [#rref("MRK-63")],[@sec-mrk-opening],[O],
  [#rref("MRK-64")],[@sec-mrk-serialization],[I], [#rref("MRK-65")],[@sec-mrk-vm],[I, V, O],
)
]

= Revision history <sec-mrk-revisions>

This section is non-normative.

The 14 December 2026 rewrite of the 10 October 2026 draft replaced `schnorr-poseidon2-merkle-indexed-2026` with PI. PL entered the registry on 15 December 2026.

#table(columns: (auto,1fr),
  table.header([*Topic*],[*Decision or change*]),
  [Indexed member],[PI's identifier and index order became final on 16 December 2026 (#rref("MRK-53")).],
  [Canonicalization],[#rref("MRK-62") and #rref("MRK-63") preserve E, PS, PL and ML compatibility.],
  [ML-DSA-44 member],[On 28 December 2026 ML took the Poseidon2 profile and a key digest in its Multikey under a new identifier (#rref("MRK-57"), #rref("MRK-65")).],
  [Assurance],[@sec-mrk-assumptions records the Table 5 assumptions.],
  [Modules and review],[Status and primitive rules moved (@sec-mrk-status, Table 8). The review corrected PL provisioning and PI vectors (#rref("MRK-64"), @sec-mrk-vec-indexed).],
)

#set heading(numbering: none)

= References <sec-mrk-refs>

== Normative references <sec-mrk-refs-normative>

#references((
  ("CID", [Sporny, M.; Jones, M. B. (eds). #emph[Controlled Identifiers v1.0]. W3C
    Recommendation, 15 May 2025. https://www.w3.org/TR/2025/REC-cid-1.0-20250515/.]),
  ("FIPS180-4", [NIST. #emph[Secure Hash Standard (SHS)]. FIPS PUB 180-4, August 2015.]),
  ("FIPS204", [NIST. #emph[Module-Lattice-Based Digital Signature Standard]. FIPS 204,
    August 2024. https://csrc.nist.gov/pubs/fips/204/final.]),
  ("JSON-LD11-API", [Kellogg, G.; Longley, D.; Champin, P.-A. (eds). #emph[JSON-LD 1.1
    Processing Algorithms and API]. W3C Recommendation, 16 July 2020.
    https://www.w3.org/TR/2020/REC-json-ld11-api-20200716/.]),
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
  ("ZK-SIGNATURE-ALGORITHMS", [The sparq project. #emph[Poseidon2 Signature Algorithms for
    Verifiable Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-signature-algorithms`, #link("../zk-signature-algorithms/").]),
  ("ZK-TERM-ENCODINGS", [The sparq project. #emph[RDF Term Encodings and Primitive Profiles
    for Zero-Knowledge Proofs]. Unofficial Proposal Draft, 24 December 2026. Published on this
    site as `zk-term-encodings`, #link("../zk-term-encodings/").]),
  ("ZKSPARQL-ANSWERS", [The sparq project. #emph[SPARQL Query Answers over Verifiable
    Credentials]. Unofficial Proposal Draft, 24 December 2026. Published on this site as
    `zksparql-answers`, #link("../zksparql-answers/").]),
))

== Informative references <sec-mrk-refs-informative>

#references((
  ("BCJZ-2021", [Brendel, J.; Cremers, C.; Jackson, D.; Zhao, M. #emph[The Provable
    Security of Ed25519: Theory and Practice]. IEEE Symposium on Security and
    Privacy, 2021. https://doi.org/10.1109/SP40001.2021.00042.]),
  ("GROVER", [Grover, L. K. #emph[A fast quantum mechanical algorithm for database search].
    STOC 1996. https://doi.org/10.1145/237814.237866.]),
  ("JSON-LD11", [Kellogg, G.; Champin, P.-A.; Longley, D. (eds). #emph[JSON-LD 1.1].
    W3C Recommendation, 16 July 2020. https://www.w3.org/TR/2020/REC-json-ld11-20200716/.]),
  ("RFC6962", [Laurie, B.; Langley, A.; Kasper, E. #emph[Certificate Transparency]. RFC
    6962, IETF, June 2013. https://www.rfc-editor.org/rfc/rfc6962.]),
  ("SHOR", [Shor, P. W. #emph[Polynomial-Time Algorithms for Prime Factorization and
    Discrete Logarithms on a Quantum Computer]. SIAM Journal on Computing 26(5), 1997.
    https://doi.org/10.1137/S0097539795293172.]),
  ("ZKSPARQL-IMPL", [The sparq project. #emph[Implementation Report for SPARQL Query Answers
    over Verifiable Credentials]. Non-normative report, 24 December 2026. Published on this
    site as `zksparql-implementation-report`,
    #link("../zksparql-implementation-report/").]),
  ("ZKSPARQL-SECURITY", [The sparq project. #emph[Security Analysis of the ZK-SPARQL
    Specifications]. Informative. Version of 24 December 2026. Published on this site as
    `zksparql-security`, #link("../zksparql-security/").]),
))
