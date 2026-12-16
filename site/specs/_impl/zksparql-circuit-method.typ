== Circuit Proof Method for SPARQL Query Answers

In the extracts below, "this document" and the numbers of tables refer to the
#link("../zksparql-circuit-method/")[circuit method] from which each extract was moved.

=== From the Status of This Document of the circuit method

The text was written against the sparq repository at commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`, the Noir compiler `nargo 1.0.0-beta.21` and the
Barretenberg prover `bb 5.0.0-nightly.20260324`, with six later changes that the text
names: configuration K3, for credentials with an `ecdsa-rdfc-2019` proof and P-256 keys,
from commit `4ec3a3c5b122` of 14 December 2026; the Poseidon2 dataset commitment of the
entry point that writes ACIR, the Abstract Circuit Intermediate Representation of
#link("../zksparql-circuit-method/#ref-NOIR")[\[NOIR\]], directly, at commit `dca91fe4f` of 14 December 2026; the opened scans,
scans over authenticated portions of a credential, of a change under review at commit
`966c30a83` of 14 December 2026 (now specified in #link("../zksparql-circuit-opened-scans/")[ZKSPARQL-CIRCUIT-OPENED-SCANS]); the circuit checks for admitting each credential
(C4) and distinguishing credentials by issuer and content (C5) of #link("../zksparql-circuit-method/#sec-circ-relation")[The relation of the circuit], at
commit `18700d3bb` of 15 December 2026; and configuration K4, for credentials under
`lms-poseidon2-merkle-2026`, at commit `9e28048d8` of 15 December 2026; and the refusal of creation times without a time zone under K3 (V17), at commit `f500b53e5` of 15 December 2026. #link(<impl-circ-status>)[Implementation status] describes that code, and the sparq project tracks each place where
it differs from this document as an implementation task. The code exchanges a request and
a presentation format of its own in place of the documents of #link("../zksparql-circuit-method/#ref-ZKSPARQL-ANSWERS")[\[ZKSPARQL-ANSWERS\]].

=== From note 11 to Table 5 of the circuit method (#link("../zksparql-circuit-method/#sec-circ-suites")[Issuance profiles, issuer policy, signature modes])

The code pairs the Poseidon2 profile with ML-DSA-44 in revealed mode, with a Multikey
that holds a digest of the public key under the private-use code `0x300004`. The
verifier takes the raw public key, released separately, and checks a signature over the
32-byte encoding of the suite's field element followed by the 32-byte encoding of the
message word.

=== From Appendix A (Test vectors) of the circuit method: Table 11, repository tests

Table 11 identifies tests in the repository format at the baseline commit and the dated exceptions of #link(<impl-circ-status>)[Implementation status]. Relative paths start at `crates/sparq-zk-query/` unless a repository directory is given. V1, V2, V4 to V6 and V9 are in `tests/proofs.rs`. _Toolchain_ marks tests that require the pinned `nargo` and `bb` and are skipped by default. The credentials of V1, V4, V5, V9, V12 and V16 have signed proof configurations that #link("../zk-merkle-cryptosuite/#req-mrk-29")[MRK-29] and #link("../zk-merkle-cryptosuite/#req-mrk-30")[MRK-30] refuse, so these rows give no evidence of completeness for admitted credentials (#link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]). Each row gives the locations or names first and the coverage below them.

#table(
  columns: (auto, 1fr),
  table.header([*Test*], [*Location or name; coverage*]),
  [V1], [`native_proof_reconstructs_inputs_and_consumes_only_after_acceptance` \ Hidden proof creation and verification with listed keys, public input reconstruction; a presentation with a changed dataset commitment, rejected. _Toolchain._],
  [V2], [`request_derives_canonical_policy_roots_and_exact_millisecond_words` \ Issuer and snapshot roots, time words.],
  [V3], [`tests/fixtures/envelope_set_roots.json` \ Set roots.],
  [V4], [`revealed_signatures_verify_natively_for_catalogued_and_validity_shapes` \ Revealed mode. _Toolchain._],
  [V5], [`issuer_policies_verify_bound_slots_before_consuming_the_challenge` \ Proof creation and verification under a trust-list reference and under open issuers; proving refused with listed keys and with a trust list that omit one of the two issuers. _Toolchain._],
  [V6], [`issuer_policy_binds_reference_and_preserves_listed_bytes` \ Trust-list bytes and digest.],
  [V7], [`tests/plan.rs`: `shape_hash_ignores_constant_values_and_variable_names` \ `tests/codegen.rs`: `constant_classes_and_generation_modes_change_the_plan_hash`, `equal_plan_hashes_generate_identical_programs` \ Plan hashes and generated programs for example pairs.],
  [V8], [`tests/statement.rs`; `zk/noir-query/core/src/ops_core_statement.nr`: `authenticated_ask_vector_matches_the_host` \ Host tests of the public input layout and binding word over the fields that the code has before item 10: items 1 to 6, the row words of item 7, and items 8 and 9; separately, a Noir conformance test that folds one fixed ASK prefix to a fixed value. The code has no result digest in item 7 of #link("../zksparql-circuit-method/#req-circ-25")[CIRC-25] (#link("../zksparql-circuit-method/#sec-circ-statement")[Encode Statement]), which EncodeResult step 3 appends (#link("../zksparql-circuit-method/#sec-circ-result")[EncodeResult]).],
  [V9], [`n0_native_proof_profile_matches_the_engine_and_refuses_altered_answers` \ Proofs for its own authenticated cases: comparison of the host evaluation with the engine except for the `slice` case, a presentation with a changed result rejected and the honest presentation accepted. _Toolchain._],
  [V10], [`tests/authentication.rs`; `zk/noir-query/envelope_tests/` \ The suite-opening fixture program, the revealed-mode C7 control, the four credential checks of C11 under K1, the K1 credential admission gadgets with the C4 coverage of #link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness] at `18700d3bb`, and the C9 test of #link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]. _Partly toolchain._],
  [V11], [`tests/coverage.rs`; `zk/noir-query/coverage.json`; `zk/noir-query/fixtures/conformance.json` \ Accepted and refused fragment cases; differential execution of operator programs without credential authentication. _Partly toolchain._],
  [V12], [`crates/sparq-zk-acir/tests/direct.rs`; `crates/sparq-zk-acir/src/crypto.rs` \ Direct ACIR; at `18700d3bb`, the C4 coverage under K2 and the C5 coverage under K2 and, by executing the generated program in `noir_graph_pair_requires_distinct_issuer_or_content`, under K1 (#link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]); at `9e28048d8`, conformance tests on K2 circuit inputs for C11 in `holder_status_and_time_are_bound_to_one_credential` and `validity_profile_refuses_open_intervals_but_preserves_policy_errors`, with SHA-256 alone (#link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]); with the Poseidon2 dataset commitment, the K2P component tests of #link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]: `poseidon2_commitment_is_a_separate_configuration` for C9 and C10 and, with `poseidon2_commitment_matches_the_host_for_every_active_prefix`, `poseidon2_commitment_rejects_the_noncanonical_encoding` and the request test `poseidon2_commitment_round_trip_through_the_request`, for C8. _Partly toolchain._],
  [V13], [Withdrawn.],
  [V14], [`js/zk-query/test` \ SHA-256 pins for catalogue programs and keys.],
  [V15], [`tests/closed_order.rs`: `order_preserves_multiplicity_and_breaks_ties_canonically` \ `tests/disclosure.rs`: `released_order_matches_the_engine_sequence` \ Solution order in the implementation.],
  [V16], [`tests/solid_paths.rs`: `hash_based_member_executes_all_six_solid_targets`, `pq_checks_issuer_signature`, `ml_dsa_member_executes_all_six_solid_targets`, `pq_checks_issuer_membership`, `pq_checks_signed_holder_literal` \ `tests/proofs.rs`: `pq_hash_based_request_round_trip`, `pq_ml_dsa_request_round_trip` \ `crates/sparq-zk/tests/hbs_noir_vectors.rs`; `zk/compose/compose_core/src/hbs.nr` \ Separate experiments at `9e28048d8`. Both generated-program experiments use the fixed request digest `[7; 32]` without a request. Both enable the repository's holder check, which takes the secret whose Poseidon2 hash is the holder key and which #link("../zksparql-circuit-method/#req-circ-46")[CIRC-46] excludes (#link(<impl-circ-status>)[Implementation status]). Six generated programs under `solid` are each executed on an honest input, with an altered result and with a wrong holder secret, the altered inputs refused. One generated `ASK {}` program with an altered randomiser `C` (#link("../zk-signature-algorithms/#req-sig-3")[SIG-3]) of the issuer signature is refused at the signature assertion. Under K4 the request test `pq_hash_based_request_round_trip` uses listed keys, hidden mode and no credential checks: one proof of an ASK query over one credential is created and verified, rejected by the verifier after the test increments the listed entry's `S.KeyLeaf` value and puts the revised request digest in the presentation, and refused on a second use of the challenge. The Rust test checks that the Noir fixture holds the native signatures at leaf indices 0 and 3; the positive Noir test `suite_vectors_verify` accepts them, and six negative Noir tests refuse an altered message, chain value, randomiser, path value, leaf index and key identifier. Under `mldsa44-poseidon2-merkle-2026` (Table 5, note 11): programs generated separately for the same six queries and one proof in `pq_ml_dsa_request_round_trip`, and, on constraints shared with K4, a reversed direction of the membership path and a holder key replaced together with its secret while the signed literal stays, each refused. _Partly toolchain._],
  [V17], [`src/ecdsa_tests.rs`: `w3c_rdfc_opening_and_query_controls` \ `tests/proofs.rs`: `ecdsa_prepared_shape_and_signed_lexical_forms` \ Under K3, from commit `4ec3a3c5b122`: the generated program of a default-graph ASK pattern over the credential of #link("../zksparql-circuit-method/#ref-VC-DI-ECDSA")[\[VC-DI-ECDSA\]] in hidden mode, executed on the honest input and refused with a changed answer, a changed cell of the first table and the altered opening and signature inputs of #link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]; from commit `f500b53e5`, a request conformance run in both modes that refuses a credential whose creation time `2024-02-29T24:00:00` has no time zone and a credential whose creation date `2026-02-29` does not exist, each with the Rust diagnostic `RDFC created` for a violation of #link("../zksparql-circuit-method/#req-circ-43")[CIRC-43] (refusal under #link("../zksparql-circuit-method/#req-circ-44")[CIRC-44]), then creates and verifies proofs of an ASK query over two credentials signed by the test, the first created at `2024-02-29T24:00:00Z`, with the answer `true`. _Toolchain._],
)

Table 11: existing tests.

=== From Appendix A (Test vectors) of the circuit method: Table 12, vector plan

#table(
  columns: (auto, 1.25fr, 3.2fr),
  table.header([*Set*], [*Operations*], [*Inputs and expected values*]),
  [R1], [`Supports`, `ResultKind`], [Accepted requests and modes and one input for every refusal branch. Include a triple term and a literal with a base direction, each in a `VALUES` block and in a nested expression; a trust requirement that names the profile while `cryptosuite` omits the identifier; holder binding under `solid`; an entry whose `bounds` has a further member such as `extra`, refused under #link("../zksparql-circuit-method/#req-circ-9")[CIRC-9]; a `VALUES` literal whose lexical form has more than $2^32 - 1$ bytes, refused (other); listed keys and accepted status digests whose canonical set roots fail, with hash outputs supplied by the test; a request without credential checks and with a trust-list reference, ok; under K1 with a simple scan, validity as the only check, `envelopeFeatures` 4 and $n + 1$ entries in `tableRowBounds` for a plan of $n$ nodes, each within the row limits, the `validityTime` `1969-12-31T23:59:59Z`, refused (credential check) at step 6, and the `validityTime` `1970-01-01T00:00:00Z`, refused (other) at step 8; holder binding whose `issuer` set holds two different IRIs with equal term hashes, with hash outputs supplied by the test, refused (credential check) at step 6, and one IRI listed twice, ok; and compiler outputs with a derived index parameter $r - 1$, ok, and with a derived index parameter $r$ and with a derived triple term, each refused (other); a subquery that reads a variable bound outside it in a form for which the pinned release returns no plan, refused (other) at step 8 under #link("../zksparql-circuit-method/#req-circ-4")[CIRC-4], for which Admit Proof Method Entry raises `PROOF_METHOD_NOT_ADMITTED_ERROR`. Under K4, `holderBinding`, `statusPolicy` and `validityTime`, each refused (credential check), and freshness, ok; a trust-list reference, open issuers and a `signatureMode` of revealed alone, each refused (other); and `ResultKind` for revealed mode, an error.],
  [R2], [Compile Plan, `EstablishKey`], [For each of K1, K2, K3, K2P and K4: query, `parameters`, plan interface, release function, canonical bytes, plan hash and key, on the derivation route and on the catalogue route. An entry without `inProofHash` and one that names SHA-256, with one plan hash and key and different request digests. A mismatching key, and a key that matches the entry while a catalogue lists it under another configuration. The release functions of the three examples of #link("../zksparql-circuit-method/#req-circ-37")[CIRC-37]. Two compilations of one query with `bounds.rowsPerTable` 8, first without `tableRowBounds` and then with the limit 2 for one node: the same nodes, wiring, variables and node order, and the capacities 8 and 2 for that node. Compile Plan on compiler outputs with a derived index parameter $r - 1$, which it returns, and with a derived index parameter $r$ and with a derived triple term, which it refuses.],
  [R3], [`Order`, `GraphName`, `Commit`], [Two credentials, signed messages, request digest, both graph names, salt and commitment. Repeat content under two tree salts for the same issuer, rejected by Build and excluded by C5. `S.Message` on a credential's `S.Signed` under each input suite, and on the same bytes of its revealed record under each input suite whose configuration supports revealed mode. Under K1 and K4, a credential whose object is `"2000-02-29T00:00:00Z05:30"^^xsd:dateTime`: its key class `0x03` under K1 and `0x00` under K4, with the leaf, root and signed message of each. Include K2P salts at and above $r$. `Order` in each supported mode with one credential per case of #link("../zksparql-circuit-method/#req-circ-23")[CIRC-23], #link("../zksparql-circuit-method/#req-circ-32")[CIRC-32] and #link("../zksparql-circuit-method/#req-circ-44")[CIRC-44], among them a `proof.verificationMethod` spelled otherwise than the last line of $c$ and a document with one blank node labelled `_:c14n7`, which RDFC-1.0 labels `_:c14n0`; under K3, separately signed configurations with no creation-time line, with the creation time `2026-12-01T12:00:00Z` and with `2026-12-01T12:00:00+01:00`, each returned, and with `2026-12-01T12:00:00` on a present line, refused by Build with `CREDENTIAL_NOT_ADMITTED_ERROR`; a direct comparison of a credential literal whose lexical form occupies 33 bytes, `"000000000000000000000000000000001"^^xsd:integer`, once in `FILTER(?n > 0)` with `?s` projected and once in `BIND((?n > 0) AS ?b)` with `?s` and `?b` projected, each refused by `Order`; under open issuers the empty sequence, which `Order` returns, with the issuer root word 1 and depth word 0; under open issuers a credential whose trust leaf is 0, refused by `Order`, and two credentials whose trust leaves have a root of 0, refused by `Prove` (not provable), each with hash outputs supplied by the test; and `Commit` with an absent salt and a salt of 31 bytes. A credential whose `@context` names `https://www.w3.org/ns/credentials/v2` alone, with a copy of the digest of row 8a, which Build admits; the same credential with a copy of another digest, one that names a further context in its `@context` and one that names it in a scoped context, each refused by Build with `CREDENTIAL_NOT_ADMITTED_ERROR`.],
  [R4], [`DecodeTrustList`], [List bytes and digest, leaves, root and paths. One list per error. Include 8192 and 8193 bytes, a seventeenth entry and a list whose issuer root fails, with hash outputs supplied by the test.],
  [R5], [`EncodeResult`, Check Released Result, Encode Statement], [ASK and a SELECT with blank nodes, a computed column and `ORDER BY`, among them the three examples of #link("../zksparql-circuit-method/#req-circ-37")[CIRC-37], a computed alias that precedes a proved blank-node column, and `SELECT ?x ?b WHERE { VALUES ?x { 10.000000001 } BIND((?x * ?x = 100.00000002) AS ?b) }` with `?b` false, and `SELECT ?x ?b WHERE { VALUES ?x { 1000000000000000.000000001 } BIND((?x * 1.000000001 > 0) AS ?b) }` with `?b` true, whose exact product has a spelling of 35 bytes and is compared as a number. Cells, result digest under each D and public inputs word by word in each mode. One result per failure, among them a result with a triple term and one with a literal with a base direction, each in a proved column of an otherwise canonical result. A snapshot with digest and bit path, a snapshot with two purposes, which has no digest under this method, and a holder message.],
  [R6], [`Prove`, `Verify`], [For each registered configuration, one complete exchange per supported mode and policy form. Include keys, credentials, request with canonical N-Quads and digest, entry, salt, commitment, dataset, result, encoded statement, proof and presentation. Test that proof with each statement field changed separately, one presentation per rejection branch, a witness per closed-list case, an input above each limit, a 65537-byte proof and a proof with a trailing byte. Give the service error for an unreachable backend, a backend run without output, an oversized proof and a rejected proof. Under open issuers, records with one verification method and two keys, which #link("../zksparql-answers/#req-vcq-pre-6")[VCQ-PRE-6] rejects, and records with one key under two verification methods, which the method accepts. Validity for a credential with and without `cred:validFrom`, and freshness, each with a `created` literal outside the class `0x03`. `MIN` and `MAX` over literals that SPARQL leaves unordered, such as `1` and `"a"`, and over different terms with equal numeric values. For each of `MIN` and `MAX`, a query in which one choice of the extremum joins to a row whose arithmetic meets a case of #link("../zksparql-circuit-method/#req-circ-6")[CIRC-6] and the other choice gives the presented result, which `Prove` proves. `COUNT(*)` over a subquery `SELECT REDUCED ?v WHERE { VALUES ?v { 1 1 } }`: the count 1 is proved, and the count 2 is refused (other). A presentation whose result binds a triple term, and one whose result binds a literal with a base direction, each rejected by `Verify` at step 3 with `METHOD_PROOF_ERROR`. The exchanges for the two queries of R5 with `?b` false and with `?b` true, each proved and accepted. For `SELECT (AVG(?v) AS ?a) WHERE { VALUES ?v { 1 0 0 } }`, whose quotient does not terminate: a direct call of `Prove` with a statement whose result binds `?a` to `0.3333333333333333`, refused (not provable) at step 3; separately, Create Answer Presentation, which raises `RESULT_NOT_PROVABLE_ERROR` at step 8. Direct calls of `Prove` with the two credentials and queries of R3 whose direct comparison reads 33 bytes, each refused (not provable) at step 2. For K1 alone under open issuers in revealed mode, a request that names `vcq:MerkleRoot` and lists `schnorr-poseidon2-merkle-2026` and `eddsa-sha256-merkle-salted-2026` in `cryptosuite`: Create Answer Presentation with a valid credential of the second member raises `NO_ACCEPTABLE_PROOF_METHOD_ERROR` at step 4, and with a valid credential of the first proceeds to Build Input Dataset. For K1 under open issuers, Create Answer Presentation with the two credentials of R3 whose trust leaves have a root of 0, with hash outputs supplied by the test: with a declining holder, `CONSENT_REFUSED_ERROR` at step 11; with an approving holder, `RESULT_NOT_PROVABLE_ERROR` at step 12. Under K3, an exchange for each of the three admitted configurations of R3 that differ in the creation-time line, each proved and accepted, and for the configuration whose creation time has no time zone a witness for which `S.Open` fails. Under open issuers in revealed mode, with no credential checks and an accepting issuer decision, an exchange over no credential for `ASK {}`, with the answer `true`, proved and accepted. A `MIN` subquery over `1` and `"a"` joined to credentials in which a later filter reads a literal of 33 bytes as a value only under the choice `1`: that choice is refused (not provable) and the choice `"a"` proved. `ASK { VALUES ?v { 1000000000 } FILTER(?v * ?v > 0) }`, whose product meets the numeric bound of #link("../zksparql-circuit-method/#req-circ-6")[CIRC-6] in every evaluation: a direct call of `Prove` with the answer `true` and one with the answer `false`, each refused (not provable) at step 3. Under `solid`, `SELECT ?v WHERE { { SELECT (SAMPLE(?n) AS ?v) WHERE { ?s <urn:n> ?n } } FILTER(?v > 0) }` over one credential triple whose object is the 33-byte literal of R3, refused (not provable) at step 3 of `Prove`; and the same query with `VALUES ?n { "000000000000000000000000000000001"^^xsd:integer }` in place of the triple pattern and the declaration `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>`, which the variants with this block below also carry, proved; and the same query with both the triple pattern and that `VALUES` block, joined in either order, each refused (not provable) at step 3, and with the triple pattern `<urn:s> <urn:n> ?n` and that `VALUES` block as the two branches of a `UNION`, in either order, over one credential whose only match has that literal as its object, each refused (not provable) at step 3. Under `solid`, `ASK {}` over one credential with an `xsd:string` object of 65 bytes of UTF-8, proved, and over the same credential with an object of 66 bytes, which C3 of #link("../zksparql-circuit-method/#req-circ-26")[CIRC-26] excludes and `Prove` refuses (not provable) at step 2; the capacity 32 of a value read stays with C10. The same for an object IRI of 65 and of 66 bytes, with the same respective outcomes. Under `solid`, `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?n WHERE { { SELECT ?n WHERE { { <urn:s> <urn:n> ?n } UNION { VALUES ?n { "000000000000000000000000000000001"^^xsd:integer } } } LIMIT 1 } FILTER(?n > 0) }` over one credential whose only match of the triple pattern has the 33-byte literal of R3 as its object, with the union in either order and with `OFFSET 1` in place of `LIMIT 1`, each refused (not provable) at step 3; the same query with the `VALUES` block alone, proved. `SELECT (SUM(?n) AS ?t) WHERE { VALUES ?n { -3000000000000000 3000000000000000 3000000000000000 } }` with the result `3000000000000000`: proved when the negative value is not last in cell order, and refused (not provable) at step 3 when it is, because the total of the two positive values meets the numeric bound of #link("../zksparql-circuit-method/#req-circ-6")[CIRC-6]. `SELECT ?a WHERE { { SELECT * WHERE { VALUES (?z ?a) { (1 2) (2 1) } } LIMIT 1 } }`, with the inner columns in the order `?a`, `?z` and the row whose `?a` cell comes first in cell order. `ASK WHERE { VALUES ?v { 1 2 } } OFFSET 1` with the answer `true`, and with `OFFSET 2` the answer `false`, each proved. `SELECT ?x WHERE { VALUES ?x { "123456789012345678901234567890a" "123456789012345678901234567890b" } } ORDER BY ?x`, whose two strings have keys of the class `0x07`, with the solutions in the order of their last characters, proved; `SELECT (MIN(?x) AS ?m)` over the same `VALUES` block, refused (not provable) at step 3. Under K4 with listed keys, for `ASK {}` with the answer `true` over no credential, the assignment of an accepted hidden-mode exchange with the signature-mode word 1, and the same assignment with the signature-mode word 0 and the binding word recomputed, which the circuit rejects; and the same pair over one credential.],
)

Table 12: vectors needed to demonstrate conformance.

=== From Appendix B (Implementation status) of the circuit method <impl-circ-status>

This section describes the sparq repository at the baseline commit
`93c687c67dbbc9d5c9f6a64a86f6c8fbba986375` of 13 December 2026, with six dated
exceptions that the text names where they apply: configuration K3 from commit
`4ec3a3c5b122` of 14 December 2026, the Poseidon2 dataset commitment of the direct ACIR
entry point at commit `dca91fe4f` of 14 December 2026, the opened scans of a change
under review at commit `966c30a83` of 14 December 2026 (Table 5, now specified in
#link("../zksparql-circuit-opened-scans/")[ZKSPARQL-CIRCUIT-OPENED-SCANS]), and the identification
of credentials by issuer and `S.Content` in C5 and the admission conditions of C4 in the
circuits, at commit `18700d3bb` of 15 December 2026
(#link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness]), configuration K4 at commit `9e28048d8` of 15 December 2026
(Table 5), and the refusal of creation times without a time zone under K3 at commit `f500b53e5` of 15 December 2026 (V17). The first column of
Table 13 gives each entry point a code, which Table 5 uses.

#table(
  columns: (1.3fr, 1.1fr, 0.9fr, 1.9fr, 1.7fr),
  table.header[Entry point][Issuer-policy forms][Modes][Credential checks][Queries],
  [E1. Rust, K1 (`crates/sparq-zk-query`)], [all three], [hidden, revealed; revealed alone
    under open issuers], [All four. Holder binding needs the opening profile
    `long-objects` or `extended`, which the request constructors for a trust-list reference
    and for open issuers leave at `solid`.], [The fragment of Table 4 within limits of the
    compiler on the variables of `GROUP BY` and of aggregates and on the outer variables of
    a correlated pattern. A `SUM` or `AVG` value becomes a result term only when it is a
    term of the credentials, a parameter, a count or a term of the caller's vocabulary.],
  [E2. Rust, K3 (`crates/sparq-zk-query`, from commit `4ec3a3c5b122`)], [listed keys],
    [hidden, revealed], [none], [As Rust with K1, with an empty caller's vocabulary.],
  [E3. Rust, K2 (`crates/sparq-zk-acir`)], [listed keys and open issuers (V12); a trust-list
    reference through the shared driver, without a test], [hidden,
    revealed], [Holder binding without `issuer` and with one key for all credentials.
    Status for a list of one bit, with the depth 32 where #link("../zksparql-circuit-method/#req-circ-19")[CIRC-19] gives 0, the
    index `"0"` and the purpose revocation, without `statusSize` and without
    `allowMissingStatus`. Validity for a credential with both
    bounds. Freshness. Times are whole seconds ending in `Z`.], [Basic patterns over IRIs
    and literals of a subset of the datatypes of Table 4; negated property sets in the
    default graph as the only paths; `COUNT` and `SAMPLE`, and the numeric aggregates over
    bound numeric operands. Blank nodes in credentials, credential graph names in a SELECT
    result, correlated patterns and general arithmetic are refused. Commit `dca91fe4f` adds
    `D.Commit` of K2P as an option of the plan (below).],
  [E4. Answers adapter (`proof-methods/answers`)], [listed keys], [one, fixed when the method
    is prepared], [none], [As Rust with K1, and from commit `4ec3a3c5b122` with K3, with an
    empty caller's vocabulary.],
  [E5. Node package (`js/zk-query`)], [listed keys], [hidden, revealed], [Those of the plans in
    its catalogue, `js/zk-query/assets/catalogue.json`, with one holder key.], [The plans
    of its catalogue, each pinned with its program and key by SHA-256.],
  [E6. Rust, K4 (`crates/sparq-zk-query`, from commit `9e28048d8`)], [listed keys],
    [hidden], [Freshness. The code also offers holder binding with a hash key, outside this
    document (below).], [As Rust with K1, with an empty caller's vocabulary.],
)

Table 13: capabilities per entry point.

At the baseline commit the code implements only the SHA-256 value of the in-proof hash, and
each of the entry points E1 to E5 runs K1, K2 or, from commit `4ec3a3c5b122`, K3. Commit
`dca91fe4f` adds `D.Commit` of Poseidon2-BN254 (Table 2) to the direct ACIR entry point as
an option of the plan, which the Noir compiler and K3 refuse\; it implements K2P's dataset
commitment alone. Under either in-proof hash
the public inputs of the code carry no result digest: the policy words follow the row words
of `EncodeResult` directly, without the 32 words of `D.Digest`. No entry point therefore
runs K2P whole (#link("../zksparql-circuit-method/#sec-circ-config")[Configurations], Table 2). The code names the option by the stored request parameter
`"commitmentHash": "poseidon2"`, omitted for SHA-256, and keeps the identifier of the hash
component unchanged\; this document selects the option by the member `inProofHash` with
the identifier of the registry (#link("../zksparql-answers/#req-vcq-hash-2")[VCQ-HASH-2]).

Commit `9e28048d8` adds K4 to the entry point E6. The code names the input suite by the
stored request parameter `issuerSuite` with the member identifier, omitted for
`schnorr-poseidon2-merkle-2026`\; this document names the suite by the member
`inputSuite` (Table 6). The caller of the code's signer supplies a function
`reserve(id, expected, next)` that atomically compares and durably advances the next
usable leaf index that #link("../zk-signature-algorithms/#req-sig-5")[SIG-5] requires. The function selects that index in the
caller's store by the key identifier, and the interface requires a distinct identifier for
each key\; drawing the identifier uniformly under #link("../zk-signature-algorithms/#req-sig-5")[SIG-5] does not check that the
store holds no index for it. The code computes the leaves of `lms-poseidon2-merkle-2026`
with the legacy timezone reading that #link("../zk-term-encodings/#req-enc-4")[ENC-4] reserves for two older members, where
this document applies the member's own reading (Table 2). The code also offers holder binding under K4
with evidence outside this document, knowledge of a secret whose Poseidon2 hash is the
holder key, which #link("../zksparql-circuit-method/#req-circ-46")[CIRC-46] refuses. The same commit adds a proving
route behind the code's `provekit` feature, off by default, which needs no reference
string and selects a hiding witness commitment. The live ProveKit test uses Schnorr
credentials. Zero knowledge for the whole proof and post-quantum credential authentication
remain unestablished for this route. Its verifier reads a verifier file that
the entry's key identifies by digest alone, so the route lacks the `B.Verify` of
#link("../zksparql-circuit-method/#sec-circ-config")[Configurations], and no measurement places its proofs within #link("../zksparql-circuit-method/#req-circ-12")[CIRC-12]. This
document registers no backend for it (#link("../zksparql-circuit-method/#req-circ-47")[CIRC-47]).

=== Code status and open evidence of the circuit method <impl-circ-open>

At sparq revision `941bc2de2`:

- The repository holds no record of how the BN254 reference string that the pinned `bb`
  retrieves was generated and pins no digest of it\; A1 of
  #link("../zksparql-circuit-method/#sec-circ-trust")[the circuit method's assumptions]
  assumes its honest generation.
- The public inputs carry no result digest under either in-proof hash, and no entry point
  runs K2P whole. The vectors R3 and R5 under K2P, salts at and above $r$ included, are not
  published.
- No generator release that conforms to the circuit method, no published vector of Table
  12, no digest of the reference string and no measurement that admitted plans fit
  #link("../zksparql-circuit-method/#req-circ-12")[CIRC-12] exist. The proof format is that
  of the `bb` release named in Table 2. The vectors, once published, are at the vector
  location of the vocabulary (`site/public/ns/vcq/vectors/`), which this revision does not
  have. The file `index.json` at that location, added after this revision, lists R1 to R6
  of Table 12, each with the status "not yet published".

The following evidence for the arguments of
#link("../zksparql-circuit-method/#sec-circ-soundness")[Soundness and completeness] is open:
proofs of the derivations, a published analysis of the Schnorr variant, of the hash-based
signature with $P$ and of Poseidon2, a justification of each reduction to a collision
assumption that names the primitive assumptions on which it still depends, a hiding
argument for the signed message and for each construction of `D.Commit`, a reduction for
ECDSA over P-256 that the configuration accepts, evidence that ties the signed quads to
steps 1 to 3 of Convert Payload with the copies of row 8a of Table 1, among them the
rejection of a credential signed with a further context that defines a credential
attribute and leaves the proof terms unchanged, and tests of these conditions. A holder
that supplies its own key under open issuers can sign any quads, and A6 assumes the
configuration, the conversion and the label assignment of such a signer as well; the
issuer decision at step 14 accepts or rejects that signer. The following pair tests issuer
behaviour and is evidence needed to remove A6 for such a signer. It sets no required
outcome of `Verify` or of Verify Answer Presentation and is separate from the decision at
step 14: from a canonical graph with one blank node, a control signed with the label
`_:c14n0` that RDFC-1.0 assigns, and a separately signed representation that carries the
label `_:c14n7` in its quads or document bytes after canonicalization, with its order,
hashes and signature recomputed, the evidence distinguishing the two.

- For each remaining admission condition of C4 other than the root count, show that the
  circuit enforces it, with a negative test that retains a single credential root and
  violates that condition alone. Under K1 and K3, for the default graph, that test signs a
  document that keeps the root, the issuer and the subject in the default graph and places
  one unrelated triple in a named graph, and checks its rejection, under K3 in both modes,
  against the acceptance of a control with every triple in the default graph.
- For the root count under K1, K2 and K3, compare a signed control with a single root
  against a nonempty graph without a node of type `cred:VerifiableCredential` and against a
  graph with two such nodes, each with its own issuer and subject, and require refusal at
  the root check in both modes.
- Under K2P, show that the circuit enforces every admission condition of C4: for the single
  credential root, with a case of zero roots and a case of two roots, and for each other
  condition, with a negative test that retains a single root. Under K4, show the same for
  every admission condition of C4 and for C5.
- For C11 under K4, a circuit test with listed keys, hidden mode and freshness alone, over a
  fixed signed creation time, that accepts when `earliestCreated` equals that time and
  refuses at the freshness comparison when `earliestCreated` advances by one millisecond,
  with the request-dependent inputs recomputed for each case.
- For C11 under K2 and K2P, run the direct emitter under each in-proof hash on an
  accepting control and on controls that each fail one check alone\; for freshness alone,
  keep validity satisfied, move `earliestCreated` past the signed creation time with the
  public inputs recomputed, and require refusal at the freshness comparison.
- For C11 under K1 and K2, compare separately signed holder key literals of one spelling
  with the datatypes `xsd:string` and `sec:multibase`, accepting the second alone\; for a
  one-bit status list, check the digest against the construction with depth 0 and, with
  that digest fixed, accept all-zero siblings and refuse a changed padding word.
- For C5 under K2P, repeat the refused and the accepted pair in revealed mode.
- For `S.KeyValid` under K1, gadget conformance tests that accept a valid issuer key and
  refuse the neutral point and a curve point outside the prime-order subgroup, each at its
  own assertion.
- For completeness, sign the credentials of the request conformance runs of V1, V4, V5 and
  V9, of those of V12 through `round_trip` and of
  `poseidon2_commitment_round_trip_through_the_request`, and of
  `pq_hash_based_request_round_trip` of V16 again over a configuration that meets
  #link("../zk-merkle-cryptosuite/#req-mrk-29")[MRK-29] and
  #link("../zk-merkle-cryptosuite/#req-mrk-30")[MRK-30], require `verified` true from
  #link("../zk-merkle-cryptosuite/#req-mrk-44")[MRK-44] and admission by Build Input Dataset
  before proving, and keep the original credentials as refusal controls at holder admission.

Holder binding under K4 is refused
(#link("../zksparql-circuit-method/#req-circ-46")[CIRC-46]). Admitting it in a later release
needs an amendment of #link("../zksparql-answers/#req-vcq-chk-3")[VCQ-CHK-3] in the main
specification that admits, for each distinct holder key in scope, method-declared evidence
of knowledge of one preimage of that key in a proof bound to the whole request, with the
secret input and the witness of Create Answer Presentation, the confidentiality of that
evidence under #link("../zksparql-answers/#req-vcq-mod-1")[VCQ-MOD-1], including the
ability to answer later requests that a prover given the secret keeps, and its error bound.
The circuit method would then need a key encoding that identifies such a key under
`sec:Multikey`\; an extraction premise of the backend for a prover that has seen simulated
proofs, stated with freshness of the verification key and the public inputs and with the
extraction error, and concluding only about the producer of the first proof for a fresh
request\; a premise that the holder draws the secret uniformly from the nonzero field
elements and keeps it private\; and a K4 control pair of holder key literals with one
spelling and separately signed datatypes, of which `sec:multibase` alone is accepted.
