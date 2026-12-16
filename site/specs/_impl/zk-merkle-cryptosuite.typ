== Merkle-Root Cryptosuites for RDF Verifiable Credentials

The passages of this part come from
#link("../zk-merkle-cryptosuite/")[Merkle-Root Cryptosuites for RDF Verifiable
Credentials]. In them, "this document" and "this draft" refer to that specification, a
requirement identifier links to its requirement, and a citation key in brackets refers to
#link("../zk-merkle-cryptosuite/#sec-mrk-refs")[its references]. An identifier ENC-n or SIG-n
links to a requirement of #link("../zk-term-encodings/")[RDF Term Encodings and Primitive
Profiles for Zero-Knowledge Proofs] or of #link("../zk-signature-algorithms/")[Poseidon2
Signature Algorithms for Verifiable Credentials], which on 16 December 2026 took over the
term encoding, the Poseidon2 profile and the two Poseidon2 signature algorithms from that
specification.

=== Test files (Appendix A.5, Table 6)

#table(
  columns: (1.15fr, 1.7fr),
  table.header([*File*], [*What it fixes*]),
  [`crates/sparq-merkle-suite/tests/suites.rs`],
  [Quad hash, root and message of A.1 and A.3. Keys for derived integer types
    and dates. Key order compared with a SPARQL engine on random literals.
    Refusals by the native verification functions.],
  [`crates/sparq-merkle-suite/tests/sha_parity.rs` and `zk/sparql-evaluator/model/tests/merkle_suite.rs`],
  [The A.1 signature, agreement between the original SHA-256 implementations
    and the legacy timezone reading.],
  [`crates/sparq-zk/src/poseidon2.rs`], [The permutation value in vector A.1 of
    #link("../zk-term-encodings/#sec-enc-vec-poseidon")[RDF Term Encodings and Primitive
    Profiles for Zero-Knowledge Proofs].],
  [`crates/sparq-merkle-suite/tests/sha_salted.rs`], [A.2, a second salt and refusals by the salted member.],
  [`crates/sparq-merkle-suite/tests/noir_pin.rs` and `crates/sparq-merkle-suite/tests/live_noir.rs`],
  [Agreement of the circuit library with native Poseidon2 on constants
    (including the A.3 suite value and the default-graph term hash of vector A.1 of
    #link("../zk-term-encodings/#sec-enc-vec-poseidon")[RDF Term Encodings and Primitive
    Profiles for Zero-Knowledge Proofs]), term
    identities and openings in hidden and revealed mode.],
  [Unit tests of `crates/sparq-zk/src/hbs.rs` and `crates/sparq-merkle-suite/src/hbs.rs`],
  [Tweak packing, digits and checksum, signing and verification, refusal of a reused or
    unrecorded leaf and refusal of altered signatures and keys
    (#link("../zk-signature-algorithms/#sec-sig-hbs")[Section 2.2 of Poseidon2 Signature
    Algorithms for Verifiable Credentials]), and the length and prefix of the Multikey
    (#link("../zk-signature-algorithms/#sec-sig-keys")[Section 2.3 of Poseidon2 Signature
    Algorithms for Verifiable Credentials]).],
  [`crates/sparq-zk/tests/hbs_noir_vectors.rs` and the tests in
    `zk/compose/compose_core/src/hbs.nr`],
  [The Rust test generates signatures of the native signer at leaf indices 0 and 3 of one
    key and checks that the circuit library's fixture holds them. The Noir tests verify
    those signatures in the circuit library and refuse an altered message, chain value,
    randomiser, path value, leaf index within the tree and key identifier. A separate Noir
    test, on a small instance of height 3 with other chain parameters, refuses the leaf
    index 13, beyond that tree, at its range check.],
)
Table 10: test files.

=== Test-vector plan (Appendix A.5)

The test-vector plan adds the following cases.

+ For each member, one JSON-LD credential with proof options, canonical quads,
  canonical configuration, salt, leaves, roots, message, `proofValue` and the
  verification result (#link("../zk-merkle-cryptosuite/#req-mrk-43")[MRK-43] through #link("../zk-merkle-cryptosuite/#req-mrk-49")[MRK-49]). For
  `eddsa-sha256-merkle-2026`, Add Proof of #link("https://www.w3.org/TR/2025/REC-vc-data-integrity-20250515/")[\[VC-DATA-INTEGRITY\]] on the credential
  with the values 18 and 19 of item 5 gives a document that Verify Proof accepts, and
  Add Proof on that document raises `PROOF_GENERATION_ERROR` (#link("../zk-merkle-cryptosuite/#req-mrk-42")[MRK-42]). Add
  Proof Set/Chain without `previousProof` on that document also raises
  `PROOF_GENERATION_ERROR`, because it restores `proof` before it calls Add Proof.
+ A secured document for each refusal under #link("../zk-merkle-cryptosuite/#req-mrk-39")[MRK-39], #link("../zk-merkle-cryptosuite/#req-mrk-3")[MRK-3],
  #link("../zk-merkle-cryptosuite/#req-mrk-4")[MRK-4], #link("../zk-merkle-cryptosuite/#req-mrk-5")[MRK-5], #link("../zk-merkle-cryptosuite/#req-mrk-29")[MRK-29] and #link("../zk-merkle-cryptosuite/#req-mrk-30")[MRK-30], an input
  exceeding a declared #link("../zk-merkle-cryptosuite/#req-mrk-28")[MRK-28] limit, and a document whose context repeats an
  equivalent definition of a proof term, accepted when the quads of #link("../zk-merkle-cryptosuite/#req-mrk-29")[MRK-29] and
  #link("../zk-merkle-cryptosuite/#req-mrk-30")[MRK-30] result. A quad with a triple term and a quad with a literal that has a
  base direction, supplied directly to the check of #link("../zk-term-encodings/#req-enc-2")[ENC-2], since conversion
  from JSON-LD produces no triple term and step 3 of Transformation refuses a base
  direction first. A document with a value that has a base direction, as a test of that
  step 3. Paired Create Proof and Verify Proof cases for a value with language tag
  `en_US`, for which Create Proof raises `PROOF_TRANSFORMATION_ERROR` and Verify Proof,
  given a proof over the quads without that statement, raises it under step 3 of
  #link("../zk-merkle-cryptosuite/#req-mrk-44")[MRK-44], and for `en-US`, whose statement the canonical quads keep with tag
  `en-us`. A document with a value object of type `rdf:dirLangString`, for which Create
  Proof raises `PROOF_TRANSFORMATION_ERROR` and Verify Proof raises it under step 3 of
  #link("../zk-merkle-cryptosuite/#req-mrk-44")[MRK-44]. A credential with the property `https://example.org/note` whose `@json`
  value is the string `"</script>"`, supplied once with the slash escaped and once without:
  both conversions give the lexical form `"</script>"`, and for fixed salt and
  configuration both give the same signed message.
+ One literal per row of Table 3 of
  #link("../zk-term-encodings/#sec-enc-key-classes")[RDF Term Encodings and Primitive
  Profiles for Zero-Knowledge Proofs] that each key profile and the legacy reading can
  reach, including payloads at the row boundaries, and both cases of the base key
  profile's all-zero rule before that table (#link("../zk-term-encodings/#req-enc-3")[ENC-3], #link("../zk-term-encodings/#req-enc-4")[ENC-4]). Among them, a short
  `xsd:string` containing U+0000, which has class `0x07`, one containing U+FFFE, which
  has class `0x06` and an invalid lexical form, and one containing U+0001, which has
  class `0x06` and a valid lexical form (#link("../zk-term-encodings/#req-enc-6")[ENC-6], #link("../zk-term-encodings/#req-enc-7")[ENC-7]). The pair
  `"1.00000001"^^xsd:decimal` and `"1.0"^^xsd:float` in a filter and in the value order
  of a canonical result (#link("../zk-term-encodings/#req-enc-7")[ENC-7]). For a method that supports `LANGDIR`, the
  query `ASK { FILTER (LANGDIR("abc"@en--ltr) = "ltr") }`, which gives true, and the
  same query with `--rtl`, which gives false (#link("../zk-term-encodings/#req-enc-5")[ENC-5], #link("../zk-term-encodings/#req-enc-7")[ENC-7]).
+ Signature encodings accepted and refused by #link("../zk-term-encodings/#req-enc-13")[ENC-13] and
  #link("../zk-signature-algorithms/#req-sig-2")[SIG-2], with verification cases for the neutral point and a
  point outside the subgroup (#link("../zk-signature-algorithms/#req-sig-1")[SIG-1]).
+ For the indexed member, the index order and issuer digest (#link("../zk-merkle-cryptosuite/#req-mrk-53")[MRK-53]),
  a path in each tree (#link("../zk-merkle-cryptosuite/#req-mrk-54")[MRK-54]), a run in the middle, empty runs
  in the middle and at each end, and intervals in classes `0x01` and `0x08`
  (#link("../zk-merkle-cryptosuite/#req-mrk-55")[MRK-55], #link("../zk-merkle-cryptosuite/#req-mrk-56")[MRK-56]). For the cases of the example in #link("../zk-merkle-cryptosuite/#sec-mrk-partial")[Section 3.10],
  a credential in which `<urn:vc:1>` has type `cred:VerifiableCredential`, issuer
  `<urn:I>` and credential subject `<urn:s>`, and `<urn:s>` has two `xsd:integer` values of
  `<urn:p>`. Its index tree orders the predicates `rdf:type`, `<urn:p>`, `<urn:p>`,
  `cred:issuer` and `cred:credentialSubject`. With the values 18 and 19, vector A.4 of
  #link("../zk-merkle-cryptosuite/#sec-mrk-vec-indexed")[that document] gives this order
  with its index keys, both roots, the issuer digest and the signed message. The values 17 and 30 under `>= 18`, and 18
  and 19 under `> 18`, each give the run at position 2 with `l = 1`. The predicates
  `<urn:absent>` and `<urn:q>`, which the credential lacks, give empty runs at positions 3
  and 5. Test the run of one quad and these empty runs under a bound of one run quad. Also
  `"255"^^xsd:unsignedByte` and `"1970-01-01"^^xsd:date` of Table 5 of
  #link("../zk-term-encodings/#sec-enc-vec-keys")[RDF Term Encodings and Primitive Profiles
  for Zero-Knowledge Proofs], both
  as data and as selector constants, and a pattern over `vcq:verifiedIssuers` and a
  `GRAPH ?g` pattern with no matching credential quad. The query
  `ASK { GRAPH ?g { ?s <https://w3id.org/sparq/vcq#verifiedIssuer> <urn:I> } }`, under a
  policy that accepts both issuers, over the credential with the values 18 and 19 issued
  once by `<urn:I>` and once by `<urn:J>`: each issuance gives an empty run, and the answer
  is true for the first and false for the second (#link("../zk-merkle-cryptosuite/#req-mrk-56")[MRK-56]). For the first, a
  selection of no path also gives true. Include one secured document violating
  each of the first three conditions of #link("../zk-merkle-cryptosuite/#req-mrk-58")[MRK-58]. For the fourth,
  supply two equal index keys directly to the ordering operation, since
  obtaining them from distinct quads would require a collision. The credential above,
  alone and with an added named graph `<urn:empty>` that holds no triple, gives the same
  canonical quads, and both pass #link("../zk-merkle-cryptosuite/#req-mrk-58")[MRK-58] and step 4 of Convert Payload, started
  from the payload or from the quads. With one triple in `<urn:empty>`, issuance refuses
  under condition 1 and both procedures refuse at step 4.
+ The content values of two credentials with the same quads under different
  salts (#link("../zk-merkle-cryptosuite/#req-mrk-35")[MRK-35]).
+ For `lms-poseidon2-merkle-2026`, a signature on one message with its `Q`, digits and
  path (#link("../zk-signature-algorithms/#req-sig-3")[SIG-3], #link("../zk-signature-algorithms/#req-sig-4")[SIG-4]), refusals of a signature with $q >= 2^20$,
  with a field element at least `r`, with one chain value changed and with one path value
  changed, and a signer that refuses a second signature with one leaf
  (#link("../zk-signature-algorithms/#req-sig-5")[SIG-5]). Two signers that expect the same record value: one reserves and
  signs, the other is refused. A signer interrupted after its reservation: the record
  stays at its advanced value, and the reserved and the skipped leaves are refused
  afterwards. An issuing processor given a provisioned key whose shared record stands at
  3: it signs with leaf 3 or above and refuses leaves 0 to 2
  (#link("../zk-merkle-cryptosuite/#req-mrk-64")[MRK-64]). A
  credential with the object `"2000-02-29T00:00:00Z05:30"^^xsd:dateTime`, whose leaf,
  root and message use the key of class `0x00` (#link("../zk-term-encodings/#req-enc-4")[ENC-4]).
+ For `eddsa-sha256-merkle-2026` and `schnorr-poseidon2-merkle-2026`, one unsecured
  document refused under #link("../zk-merkle-cryptosuite/#req-mrk-62")[MRK-62] for each
  listed code point or range (U+0000 to U+0009, U+000B, U+000C, U+000E to U+001F, U+007F,
  U+FFFE, U+FFFF), using U+0009 for the range U+0000 to U+0009, with clean proof options:
  Create Proof raises `PROOF_TRANSFORMATION_ERROR`. The same documents secured with a proof
  that passes steps 4 to 7 of #link("../zk-merkle-cryptosuite/#req-mrk-44")[MRK-44]:
  Verify Proof raises `PROOF_TRANSFORMATION_ERROR` under its step 3. A whole-tree opening
  with a checked configuration of the U+0009 document refuses under
  #link("../zk-merkle-cryptosuite/#req-mrk-63")[MRK-63]. One accepted credential whose
  literals contain LF, CR, `"` and `\`.

=== Implementation status (Status of This Document, Section 2.5 and Appendix B) <impl-mrk-status>

This section is non-normative. #emph[Specified] refers to this document,
#emph[implemented] to the sparq repository at commit `93c687c67`, unless a passage
below names another commit,
#emph[demonstrated] to its tests, and #emph[pending] to work awaiting inclusion in the
repository at the commit that applies.

This document was written against the sparq repository at commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`. That code issues and verifies three of the
members over canonical N-Quads. The text of `lms-poseidon2-merkle-2026` follows the
repository at commit `9e28048d86fca3a781f0991dc34d87eee7054fed`, whose code issues and
verifies that member as well. The steps that start from a JSON-LD document and the
`proofValue` encoding are specified here and have no implementation yet. The sparq
project tracks each difference between the code and this document as an implementation
task.

#table(
  columns: (1.7fr, 0.8fr, 1.9fr, 1.9fr, 1.3fr),
  table.header[Member][Specified][Implemented: issue and verify over canonical
    N-Quads][Implemented: opened by a proof method][Demonstrated],
  [`eddsa-sha256-merkle-2026`], [yes], [`sparq-merkle-suite`, module `sha256`], [The
    relation model of the zkVM proof method (`zk/sparql-evaluator/model`), by whole-tree
    opening with a checked configuration read as N-Quads. The protocol host of that
    method refuses the member. Table 14 in the #link(<impl-zkvm-status>)[zkVM status
    section of this report] gives the support of its low-level host and its answers
    adapter.],
    [`suites.rs`, `sha_parity.rs`],
  [`eddsa-sha256-merkle-salted-2026`], [yes], [`sparq-merkle-suite`, module
    `sha256_salted`, behind the feature `sha256-salted`], [no], [`sha_salted.rs`],
  [`schnorr-poseidon2-merkle-2026`], [yes], [`sparq-merkle-suite`, module `poseidon`],
    [The circuit library `zk/noir-query/core` and the circuit proof method
    (`crates/sparq-zk-query`), by whole-tree opening with an issuer-attested
    configuration. The holder's verification that #link("../zk-merkle-cryptosuite/#req-mrk-52")[MRK-52] requires runs on
    N-Quads.], [`suites.rs`, `noir_pin.rs`, `live_noir.rs`],
  [`mldsa44-sha256-merkle-2026`], [yes], [pending], [pending], [no],
  [`lms-poseidon2-merkle-2026`], [yes], [`sparq-merkle-suite`, module `hbs`,
    with the signature of `sparq-zk`, module `hbs`, at commit `9e28048d8`. The caller
    supplies a function `reserve(id, expected, next)` that atomically compares and
    durably advances the next usable leaf index that #link("../zk-signature-algorithms/#req-sig-5")[SIG-5] requires, selected
    in the caller's store by the key identifier. The interface requires a distinct
    identifier for each key\; drawing it uniformly under #link("../zk-signature-algorithms/#req-sig-5")[SIG-5] does not check
    that the store holds no index for it.], [The circuit library
    (`zk/compose/compose_core`, module `hbs`, and `zk/noir-query/core`, module
    `suite_pq`) and the circuit proof method, by whole-tree opening in hidden mode.],
    [Table 10 for the native signature and the circuit library. In
    `crates/sparq-zk-query`, separately: generated programs of six queries executed, with
    an altered result refused; one program with an altered randomiser refused; one
    proof without credential checks created and verified, skipped by default.],
  [`schnorr-poseidon2-merkle-pos-2026`], [yes], [pending: module
    `indexed` of `sparq-merkle-suite`, in a change under review], [pending: path and
    range openings in the circuit library, in the same change], [pending],
)

Table 11: status of the members.

The code of `schnorr-poseidon2-merkle-pos-2026` is under review at sparq commit
`966c30a83`, separate from commit `93c687c67`. At commit `941bc2de2` the indexed member
is not in the code. Its vector A.4 was computed with the functions of the module `poseidon`
of `sparq-merkle-suite` that also compute vector A.3 (term identity, quad hash, leaf, inner
node and the hash `P`), composed as
#link("../zk-merkle-cryptosuite/#req-mrk-53")[MRK-53] specifies. Its index order agrees
with the order that case 5 of the plan states, and no implementation of the member has
reproduced its digests.

At commit `9e28048d8` the repository also issues, verifies and opens credentials under
the identifier `mldsa44-poseidon2-merkle-2026`, which pairs the Poseidon2 profile with
ML-DSA-44. Its Multikey carries a digest of the public key under the private-use code
`0x300004`. Its verifier takes the raw public key, released separately, and checks a
signature over the 32-byte encoding of the suite's field element followed by the 32-byte
encoding of the signed message. The tests `ml_dsa_member_executes_all_six_solid_targets`,
`pq_checks_issuer_membership`, `pq_checks_signed_holder_literal` and
`pq_ml_dsa_request_round_trip` in `crates/sparq-zk-query` cover it. This document does
not register that identifier, and `mldsa44-sha256-merkle-2026` stays pending.

The code does not yet meet every requirement of this draft. The sparq project records each
place where the code differs from this draft as an implementation task, named by the
requirement identifiers of this document. The code of `lms-poseidon2-merkle-2026` at
commit `9e28048d8` and the change under review for the indexed member compute comparison
keys with the legacy timezone reading, which #link("../zk-term-encodings/#req-enc-4")[ENC-4] reserves for two older
identifiers. The change under review refuses to issue a credential with a literal on
which the two readings give different keys. The keys of the quads of every credential
that it issues therefore agree with the reading of #link("../zk-term-encodings/#req-enc-4")[ENC-4], and the key of the
`created` value of the proof configuration takes the reading of
#link("https://www.w3.org/TR/2012/REC-xmlschema11-2-20120405/")[\[XMLSCHEMA11-2\]].

At sparq commit `941bc2de2`, of the code that verifies Ed25519 issuer signatures only the
module `sha256_salted` of `sparq-merkle-suite`, for `eddsa-sha256-merkle-salted-2026`,
checks that the key bytes are the canonical encoding of their point, as
#link("../zk-term-encodings/#req-enc-12")[ENC-12] requires. The module `sha256`, for
`eddsa-sha256-merkle-2026`, and the authorization table of the zkVM relation model
(`zk/sparql-evaluator/model`) check only that the point has order greater than 8.

At commit `941bc2de2` neither `eddsa-sha256-merkle-2026` nor
`schnorr-poseidon2-merkle-2026` implements
#link("../zk-merkle-cryptosuite/#req-mrk-62")[MRK-62].
