== Circuit Proof Method for SPARQL Query Answers

In the extracts below, "this document" and the numbers of tables refer to the
#link("../zksparql-circuit-method/")[circuit method] from which each extract was moved.

=== From the Status of This Document of the circuit method

The default toolchain uses the Noir compiler `nargo 1.0.0-beta.21` and the Barretenberg
prover `bb 5.0.0-nightly.20260324`. The compiler and the direct backend both emit
Abstract Circuit Intermediate Representation (ACIR, #link("../zksparql-circuit-method/#ref-NOIR")[\[NOIR\]]).
The code uses local requests and presentations. #link(<impl-circ-status>)[Implementation status]
compares them with the circuit method and #link("../zksparql-circuit-method/#ref-ZKSPARQL-ANSWERS")[\[ZKSPARQL-ANSWERS\]].

=== Configuration K5

The code implements K5 since `9e28048d8` (E7 below). Its local revealed record carries the
1312-byte raw key in `publicKey`. A record of
#link("../zksparql-answers/#req-vcq-pre-5")[VCQ-PRE-5] has no such member, so under
#link("../zksparql-circuit-method/#req-circ-49")[CIRC-49] the verifier service holds the raw key.

=== Repository tests

#link("../zksparql-circuit-method/#sec-circ-config")[Circuit Table 3] defines
the K codes for configurations. The #link("../zksparql-circuit-method/#sec-circ-relation")[circuit relation]
defines conditions C1–C11. The following table lists tests and expected decisions at `4b18f3d58`
(16 December 2026). Some rows also identify earlier revisions. Paths start at
`crates/sparq-zk-query/` unless a repository directory is given. V1, V2, V4–V6
and V9 are in `tests/proofs.rs`. _Toolchain_ marks cases that require the pinned
tools. _Partly toolchain_ means only some cases in the row require them.
See #context link(if target() == "html" { "#impl-circ-open" } else { <impl-circ-open> })[open evidence] for completeness.

#table(
  columns: (auto, 1fr),
  table.header([*Test*], [*Location or name; coverage*]),
  [V1], [`native_proof_reconstructs_inputs_and_consumes_only_after_acceptance` \ Hidden mode with listed keys. The test expects public input reconstruction, acceptance of the valid proof and rejection of a commitment mismatch. _Toolchain._],
  [V2], [`request_derives_canonical_policy_roots_and_exact_millisecond_words` \ Issuer and snapshot roots, time words.],
  [V3], [`tests/fixtures/envelope_set_roots.json` \ Set roots.],
  [V4], [`revealed_signatures_verify_natively_for_catalogued_and_validity_shapes` \ Revealed mode. The test also expects refusal of a policy that gives only an issuer root. _Toolchain._],
  [V5], [`issuer_policies_verify_bound_slots_before_consuming_the_challenge` \ Expect verification under a trust-list reference and open issuers, and prover refusal for incomplete issuer sets under listed keys and a trust-list reference. _Toolchain._],
  [V6], [`issuer_policy_binds_reference_and_preserves_listed_bytes` \ Trust-list bytes and digest.],
  [V7], [`tests/plan.rs`: `shape_hash_ignores_constant_values_and_variable_names` \ `tests/codegen.rs`: `constant_classes_and_generation_modes_change_the_plan_hash`, `equal_plan_hashes_generate_identical_programs` \ Plan hashes and generated programs for example pairs.],
  [V8], [`tests/statement.rs` and `zk/noir-query/core/src/ops_core_statement.nr` \ Host layout and binding fold tests. `authenticated_ask_vector_matches_the_host` checks a fixed ASK prefix in Noir. At `1ccc8c1c7`, `revealed_statement_vector_matches_the_circuit_library` and `ops_core_statement.nr` check the same words of a revealed ASK with two records, and `statements_separate_answers_that_share_their_proved_rows` expects distinct result digests for two presented orders.],
  [V9], [`n0_native_proof_profile_matches_the_engine_and_refuses_altered_answers` \ Compares host and engine evaluation on authenticated cases except `slice`. Expects acceptance of the correct result and rejection of an incorrect one. _Toolchain._],
  [V10], [`tests/authentication.rs` and `zk/noir-query/envelope_tests/` \ K1 opening fixtures, revealed C7, C9 scans, all four C11 checks and C4 admission at `18700d3bb`. At `1ccc8c1c7`, `tests/authentication.rs` also expects refusal of exchanged records, verification methods or issuers of two slots (C6). _Partly toolchain._],
  [V11], [`tests/coverage.rs`; `zk/noir-query/coverage.json`; `zk/noir-query/fixtures/conformance.json` \ Accepted and refused fragment cases; differential execution of operator programs without credential authentication. _Partly toolchain._],
  [V12], [`crates/sparq-zk-acir/tests/direct.rs` and `crates/sparq-zk-acir/src/crypto.rs` \ At `18700d3bb`, K2 covers C4 and C5. The opt-in `noir_graph_pair_requires_distinct_issuer_or_content` covers K1 C5. At `9e28048d8`, `holder_status_and_time_are_bound_to_one_credential` and `validity_profile_refuses_open_intervals_but_preserves_policy_errors` cover K2 holder, status and validity inputs under SHA-256 (C11). At `1ccc8c1c7`, `result_digest_bytes_enter_the_statement_binding` and `every_revealed_block_matches_its_own_opening` cover K2 item 7 and item 10 (C1, C6). \
    For K2P, `poseidon2_commitment_keeps_credential_distinctness` covers hidden C5. The C8 tests are `poseidon2_commitment_matches_the_host_for_every_active_prefix`, `poseidon2_commitment_rejects_the_noncanonical_encoding` and `poseidon2_commitment_round_trip_through_the_request`. The test `poseidon2_commitment_is_a_separate_configuration` covers C8–C10. _Partly toolchain._],
  [V13], [Withdrawn.],
  [V14], [`js/zk-query/test` \ SHA-256 pins for catalogue programs and keys.],
  [V15], [`tests/closed_order.rs`: `order_preserves_multiplicity_and_breaks_ties_canonically` \ `tests/disclosure.rs`: `released_order_matches_the_engine_sequence` \ Solution order in the implementation.],
  [V16], [At `9e28048d8`, `tests/solid_paths.rs` covers the K4 suite in `hash_based_member_executes_all_six_solid_targets` and `pq_checks_issuer_signature`. K5 has `ml_dsa_member_executes_all_six_solid_targets`, `pq_checks_issuer_membership` and `pq_checks_signed_holder_literal`, and from `1ccc8c1c7` `pq_checks_released_method` and `pq_checks_released_issuer`. Both sets of six queries include a local holder check outside #link("../zksparql-circuit-method/#req-circ-46")[CIRC-46] and #link("../zksparql-circuit-method/#req-circ-49")[CIRC-49]. Expect valid cases to pass and negative controls to fail. \
    In `tests/proofs.rs`, the opt-in tests `pq_hash_based_request_round_trip` (K4, hidden) and `pq_ml_dsa_request_round_trip` (K5, revealed) expect ASK `true` with listed keys and rejection of invalid presentations and replay. \
    For #link("../zk-signature-algorithms/#req-sig-3")[SIG-3], `noir_vectors_match_the_rust_signer` in `crates/sparq-zk/tests/hbs_noir_vectors.rs` checks fixture agreement. In `zk/compose/compose_core/src/hbs.nr`, `suite_vectors_verify` expects acceptance and the negative controls expect refusal. _Partly toolchain._],
  [V17], [`src/ecdsa_tests.rs` and `tests/proofs.rs` \ `w3c_rdfc_opening_and_query_controls` covers the K3 #link("../zksparql-circuit-method/#ref-VC-DI-ECDSA")[\[VC-DI-ECDSA\]] credential program for a default-graph ASK in hidden mode (`4ec3a3c5b122`). In both modes the opt-in `ecdsa_prepared_shape_and_signed_lexical_forms` test (`f500b53e5`) expects ASK `true` for a pair of zoned creation times. It expects the prover to refuse an unzoned time or an invalid leap day with `RDFC created` (#link("../zksparql-circuit-method/#req-circ-43")[CIRC-43], #link("../zksparql-circuit-method/#req-circ-44")[CIRC-44]). At `1ccc8c1c7`, `rdfc_admission_in_generated_program` also expects refusal of exchanged verification methods or issuers of two slots (C6). _Toolchain._],
)

Coverage by condition, at sparq commit `18700d3bb`: K1 V10 also expects rejection of named graphs, and the opt-in K3 test `rdfc_admission_in_generated_program` covers credential root restrictions in both modes (C4). K1 and K2 V12 and the K3 controls expect rejection of duplicate credentials and acceptance of distinct content in both modes (C5). K1 V11 compares operator assignments with sparq and expects rejection in negative cases. V10 covers three graph types and four issuer scans, K3 V17 ASK and scans, K2P V12 an empty-pattern ASK and a SELECT join, and K4 V16 result checks (C9–C10). K2 V12 expects refusal for invalid holder, status and validity evidence (C11).

The #link("https://github.com/sparq-org/sparq/tree/93c687c67dbbc9d5c9f6a64a86f6c8fbba986375/formal/zk-sparql-lean")[Lean 4 model] at `93c687c` proves exact scan, pair, unary and binary tables, given sorting networks or ordered input for the unary and binary checks. `Query.checked_answer` composes the table checks. Lowering covers default and GRAPH patterns, joins, local filters, MINUS and independent `FILTER NOT EXISTS`. `Network.sound` proves only that a network permutes its input. Lowering assumes exact slots, injective codes, faithful class order including ENC-7 ties, columns, capacities and flags. Parsing, correlation, paths, slicing, general expressions and aggregation lie outside lowering, and correspondence with the Noir and Rust code rests on inspection.

=== From Appendix A (Test vectors) of the circuit method: Table 11, vector plan

In Table 11, $r$ is the field order and D is the configuration’s in-proof hash
(#link("../zksparql-circuit-method/#sec-circ-config")[Tables 2 and 3]).

#table(
  columns: (auto, 1.25fr, 3.2fr),
  table.header([*Set*], [*Operations*], [*Inputs and expected values*]),
  [R1], [`Supports`, `ResultKind`], [Cover each supported request and mode and each refusal, including triple terms, base directions, suite selection, holder binding, set roots, literal lengths and #link("../zksparql-circuit-method/#req-circ-9")[CIRC-9] bounds. Under K1 expect step 6 credential checks to precede step 8 plan checks. Cover issuer set equality and derived index limits. For a correlated subquery that the pinned release cannot compile, expect `other` at step 8 under #link("../zksparql-circuit-method/#req-circ-4")[CIRC-4] and `PROOF_METHOD_NOT_ADMITTED_ERROR` at admission. Under K4 and K5 expect acceptance of freshness, credential-check refusal for holder binding, status and validity, and `other` for unsupported issuer policies and for requests without the mode of the configuration. Expect a `ResultKind` error for the other mode.],
  [R2], [Compile Plan, `EstablishKey`], [For every configuration cover derivation and catalogue lookup. Compare the plan interface, release function, canonical bytes, hash and key. Compare implicit and explicit SHA-256 for every configuration except K2P. Expect equal plan hashes and keys and distinct request digests. Expect rejection of key and catalogue mismatches. Cover the #link("../zksparql-circuit-method/#req-circ-37")[CIRC-37] release example, node capacity changes with fixed wiring, acceptance of a derived index of $r - 1$ and refusal of $r$ or a derived triple term.],
  [R3], [`Order`, `GraphName`, `Commit`], [Cover signed messages and graph names for two credentials, agreement with revealed messages where supported, and rejection of duplicates under C5. Compare the date-time key profiles of K1, K4 and K5. Include K2P salts at and above $r$ and refusal of absent or short salts. \
    Cover every credential refusal in #link("../zksparql-circuit-method/#req-circ-23")[CIRC-23], #link("../zksparql-circuit-method/#req-circ-32")[CIRC-32] and #link("../zksparql-circuit-method/#req-circ-44")[CIRC-44], including method identifiers and canonical blank node labels. Under K3 expect acceptance of absent and zoned creation times. Expect `CREDENTIAL_NOT_ADMITTED_ERROR` for unzoned creation times and disallowed contexts. Under open issuers expect acceptance of the empty sequence, `Order` refusal for invalid trust leaves and `Prove` refusal for invalid roots.],
  [R4], [`DecodeTrustList`], [Cover list bytes, digest, leaves, root and paths. Expect acceptance at the size limits and refusal for excess bytes, excess entries, invalid roots and each other decoding error.],
  [R5], [`EncodeResult`, Check Released Result, Encode Statement], [Cover ASK and SELECT with blank nodes, computed columns and `ORDER BY`, including #link("../zksparql-circuit-method/#req-circ-37")[CIRC-37]. Include equality and product comparisons under exact decimal arithmetic. Check cells, result digest under each D and public inputs per mode. Cover every result failure, including triple terms and base directions. Cover the holder message, the snapshot digest and bit path, and refusal of a dual-purpose snapshot.],
  [R6], [`Prove`, `Verify`], [Plan one successful exchange for each combination of configuration, mode and issuer policy supported by #link("../zksparql-circuit-method/#sec-circ-suites")[Table 5]. Cover statement checks, witness exclusions, input and proof limits, proof parsing and backend errors. Include the corresponding service errors. For open issuers use records admitted under #link("../zksparql-answers/#req-vcq-pre-6")[VCQ-PRE-6]. Check ordered record correspondence under #link("../zksparql-answers/#req-vcq-stm-4")[VCQ-STM-4] and, for open issuers, #link("../zksparql-answers/#req-vcq-aut-4")[VCQ-AUT-4]. With an otherwise valid exchange expect `Verify` to return `ok` for corresponding records. A proof rejected for failed correspondence gives `METHOD_PROOF_ERROR` at service step 13. \
    Cover validity, freshness, K3 creation times and K1 suite selection under open issuers. Expect `NO_ACCEPTABLE_PROOF_METHOD_ERROR` for an ineligible suite, `CONSENT_REFUSED_ERROR` for declined consent and `RESULT_NOT_PROVABLE_ERROR` for an approved but unprovable result. Include an accepted empty input in revealed mode under open issuers. \
    Cover `MIN`, `MAX` and `GROUP_CONCAT` choices, joins, subqueries, `SAMPLE`, `UNION`, `SUM`, solution order, ASK slices and the decimal comparisons in R5. Expect proof for admissible evaluations and refusal for unavoidable #link("../zksparql-circuit-method/#req-circ-6")[CIRC-6] exclusions. For two identical rows in a `REDUCED` subquery the registered count is one. Expect refusal of two (`other`). Expect a nonterminating `AVG` rounded to 18 fractional digits. For a total out of range expect direct refusal and `RESULT_NOT_PROVABLE_ERROR` at Create step 8. Cover double and float operands, `ORDER BY` with `LIMIT` and CONSTRUCT. Expect `Verify` to reject triple terms and base directions at step 3. \
    Test the `solid` object limits in C3 of #link("../zksparql-circuit-method/#req-circ-26")[CIRC-26] and the C10 evaluation cases separately. Expect proof within the limits and refusal at `Prove` step 2 for excluded inputs or step 3 for excluded evaluations. Under K4 test #link("../zksparql-circuit-method/#req-circ-46")[CIRC-46] mode enforcement on empty and nonempty inputs. Expect acceptance in hidden mode and rejection in revealed mode. Under K5 test #link("../zksparql-circuit-method/#req-circ-49")[CIRC-49] with the modes exchanged and refusal of a raw key with another digest.],
)

Table 11. Planned conformance vectors as of 16 December 2026.

=== Implementation status of the circuit method <impl-circ-status>

This section describes main on 16 December 2026 (`4b18f3d58`). Since `93c687c67dbbc9d5c9f6a64a86f6c8fbba986375`,
`4ec3a3c5b122` added K3, `18700d3bb` added C4 admission and C5 identity by issuer
and `S.Content` (#link("../zksparql-circuit-method/#sec-circ-relation")[Circuit relation]),
`9e28048d8` added K4 and K5, `f500b53e5` enforced zoned K3 creation times (V17) and
`1ccc8c1c7` (28 December 2026) completed the public words of
#link("../zksparql-circuit-method/#req-circ-25")[CIRC-25].
#link("../zksparql-circuit-opened-scans/")[Opened scans] at `966c30a83` are outside main at this snapshot.

Local requests use `urn:sparq:vcq:method:noir-query:v1`, which the circuit method has
replaced by `urn:sparq:vcq:method:noir-query:v2`. At `bb405ff04` (24 December 2026)
the generator on main names the first IRI and does not write plan version 18, which `v2` requires
for many queries (#link(<impl-plan-status>)[Query plans]). Registering the local algorithm changes described here would require
a new method IRI under #link("../zksparql-circuit-method/#req-circ-29")[CIRC-29].

Local requests have no `generator` value in the form of
#link("../zksparql-circuit-method/#req-circ-48")[CIRC-48]. At the same commit `Cargo.lock` fixes the Rust dependencies by digest and `rust-toolchain.toml` the Rust version.
The Noir packages under `zk/noir-query` and `zk/compose` name their dependencies by Git tag,
where CIRC-48 asks for a digest or a full commit.

Native Noir supports bounded CONSTRUCT (`200da4d8d`). Its `GraphRdfc10` contract
stores canonical default-graph N-Triples in the `resultGraph` string. The plan
fixes template structure and takes constants as parameters. The final projection
retains the template variables. Before projection the evaluator slices rows
in ascending lexicographic order, taking columns in input schema order. It
compares each cell by bound flag (`bound`), identity encoding (`enc`), term
kind (`kind`) and blank node scope (`scope`), in that order.

The compiler counts pairs before duplicate removal. It multiplies the final
projection capacity by the number of template triples and allows at most 64 pairs. With three template triples,
`tests/proofs.rs` expects preparation to accept row limits `[32,32,2]` and
refuse a uniform ceiling of 32. An empty template reserves padding for one
triple per row. The circuit checks equality of the triple sets up to a bijection
of blank nodes. The verifier recanonicalizes the graph.

The local RDFC-1.0 canonicalizer allows 64 quads, 2²⁰ bytes each for input and
output, 64 calls to Hash N-Degree Quads and 2²⁰ permutation steps. Graph cells
encode `c14n0` as 1 and, since `1ccc8c1c7`, SELECT cells encode `b0` as 1
(#link("../zksparql-circuit-method/#req-circ-13")[CIRC-13]). The code numbers SELECT labels in the
order of its result table before it sorts the rows.
#link("../zksparql-answers/#sec-canonical-result")[CanonicalResult] numbers them by first
occurrence in the presented rows.

`tests/construct.rs` covers empty graph release and a `LIMIT 1` slice whose input
has variables absent from the template. `src/ecdsa_tests.rs` covers K3 release
and witness rendering. The opt-in graph exchange in `tests/proofs.rs` expects
verification to reject a graph mismatch.

Releasing a local graph string and presenting it through Answers are separate
steps. See #link("../zksparql-answers/#req-vcq-pre-3")[VCQ-PRE-3] for the JSON-LD
graph object, #link("../zksparql-answers/#sec-alg-create")[Create step 8] for
eligibility and resource errors, and #link("../zksparql-answers/#sec-canonical-result")[CanonicalResult]
for language tags and canonical N-Quads.

Since `037245b87`, `REDUCED` has `DISTINCT` semantics only as the final operator
of the outer SELECT. For two identical projections,
`tests/closed_operators.rs` expects two occurrences in a subquery, one after
`OFFSET 1` and one at terminal release. Explicit `DISTINCT` applies at its
algebra position. These local query choices leave conformance to
#link("../zksparql-circuit-method/#req-circ-4")[CIRC-4] and
#link("../zksparql-circuit-method/#req-circ-5")[CIRC-5] unestablished.

#table(
  columns: (1.3fr, 1.1fr, 0.9fr, 1.9fr, 1.7fr),
  table.header[Entry point][Issuer-policy forms][Modes][Credential checks][Queries],
  [E1. Rust, K1 (`crates/sparq-zk-query`)], [all three], [hidden, revealed; revealed alone
    under open issuers], [All four. Holder binding needs the opening profile
    `long-objects` or `extended`, which the request constructors for a trust-list reference
    and for open issuers leave at `solid`.], [SELECT, ASK and bounded CONSTRUCT within
    compiler limits on grouping, aggregates and correlated variables. Releasing `SUM`
    or `AVG` requires a credential term, parameter, count or caller vocabulary term.],
  [E2. Rust, K3 (`crates/sparq-zk-query`, from commit `4ec3a3c5b122`)], [listed keys],
    [hidden, revealed], [none], [As Rust with K1, with an empty caller's vocabulary.],
  [E3. Rust direct ACIR (`crates/sparq-zk-acir`, K2 and K2P)], [Listed keys and open issuers (V12). The shared driver also supports trust-list references.], [Hidden and revealed, revealed alone under open issuers], [Holder binding without `issuer` and with one key for all credentials.
    With status enabled, each credential needs a revocation entry for a one-bit list at index `"0"` with implicit size. Conformance to
    #link("../zksparql-circuit-method/#req-circ-19")[CIRC-19] remains open.
    Validity requires both bounds. Credential date-time literals use whole seconds ending in `Z`. The policy supplies validity and freshness instants in Unix epoch milliseconds.], [SELECT and ASK only.
    Basic patterns over IRIs and some Table 4 literals, default-graph negated property
    sets as the only paths, `COUNT`, `SAMPLE` and numeric aggregates on bound numbers.
    E3 refuses credential blank nodes, projected credential graph names,
    correlated patterns and general arithmetic.],
  [E4. Answers adapter (`proof-methods/answers`)], [listed keys], [one, fixed at preparation],
    [none], [K1 and K3 with an empty caller vocabulary. E4 accepts a subset of native SELECT and ASK. It rejects dataset clauses,
    `BIND`, grouping, `OPTIONAL` and slices.],
  [E5. Node package (`js/zk-query`)], [listed keys], [hidden, revealed], [Catalogue checks
    with one holder key.], [SELECT and ASK plans in `js/zk-query/assets/catalogue.json`
    only, with SHA-256 program and key pins.],
  [E6. Rust, K4 (`crates/sparq-zk-query`, from commit `9e28048d8`)], [listed keys],
    [hidden], [Freshness. The code also offers holder binding with a hash key, outside this
    document (below).], [As Rust with K1, with an empty caller's vocabulary.],
  [E7. Rust, K5 (`crates/sparq-zk-query`, from commit `9e28048d8`)], [listed keys],
    [revealed], [As E6.], [As E6.],
)

E3 provides partial support for K2P. V12 covers the Poseidon2-BN254 dataset
commitment (`dca91fe4f`, on main at `ad9e3d943`). The stored request
selects Poseidon2 with `"commitmentHash": "poseidon2"`. The local binary plan
includes the marker `poseidon2-commitment`, changing its hash. SHA-256, used by
Noir, is the default. For SHA-256 the stored request leaves `commitmentHash`
unset and the plan retains the earlier bytes.
The draft selects D through `inProofHash` (#link("../zksparql-answers/#req-vcq-hash-2")[VCQ-HASH-2])
separately from plan bytes (#link("../zksparql-circuit-method/#req-circ-11")[CIRC-11]).

Since `1ccc8c1c7`, `src/statement.rs`, `src/canonical_result.rs` and `src/revealed.rs` write the
eleven items of #link("../zksparql-circuit-method/#req-circ-25")[CIRC-25] in order for local plans.
Item 7 ends with the 32 digest bytes under the hash of the dataset commitment
(#link("../zksparql-circuit-method/#sec-circ-result")[EncodeResult] step 3). The Noir library and the
direct backend enforce C6 for the message, key, verification method and issuer of each slot and
C7 for the same issuer (#link("../zksparql-circuit-method/#req-circ-26")[CIRC-26]), for K1–K5 and K2P. Record checks compare
`securingMechanism` and `cryptosuite` with the suite
(#link("../zksparql-circuit-method/#req-circ-33")[CIRC-33]) and take issuer and key from the policy
or, for open issuers, from the record in slot order. The encoder applies `bounds.credentials`
before padding. At a limit of three it pads three records to capacity four and refuses four records.
Rows are always in cell order, because local plans have no result node with order flag 1
(#link("../zksparql-query-plan/#req-plan-20")[PLAN-20]). The digest covers the presented order.

E6 and E7 store the member identifier in `issuerSuite`. Requests using the default
`schnorr-poseidon2-merkle-2026` leave this parameter unset. Table 6 calls it `inputSuite`.
The signer’s caller supplies `reserve(id, expected, next)`, which atomically compares
and durably advances the next leaf index in the caller’s store. Each K4 key needs a distinct
identifier (#link("../zk-signature-algorithms/#req-sig-5")[SIG-5]). K4 leaf encoding uses the legacy timezone
reading of #link("../zk-term-encodings/#req-enc-4")[ENC-4]. Conformance to Table 2 remains unestablished.

Commit `9e28048d8` added the optional `provekit` route. The ProveKit CLI uses
Noir `1.0.0-beta.26`. The driver in `src/driver/provekit.rs` checks the exact
compiler revision. This route uses a hiding witness commitment. The live test
uses Schnorr credentials. Whole-proof zero knowledge,
post-quantum credential authentication and conformance to `B.Verify` in
#link("../zksparql-circuit-method/#sec-circ-config")[Configurations] and to
#link("../zksparql-circuit-method/#req-circ-12")[CIRC-12] remain unestablished.
Backend registration under #link("../zksparql-circuit-method/#req-circ-47")[CIRC-47] remains open.

=== Code status and open evidence of the circuit method <impl-circ-open>

At `941bc2de2`, the proof format follows the `bb` release in Table 2. Evidence for
a conforming generator release, the origin and digest of the BN254 reference string
and the #link("../zksparql-circuit-method/#req-circ-12")[CIRC-12] limit remains open.
CI1 assumes honest generation of the reference string
(#link("../zksparql-circuit-method/#sec-circ-trust")[the circuit method’s assumptions]).
At `4b18f3d58`, `site/public/ns/vcq/vectors/index.json` lists R1–R6 of Table 11
as unpublished, including the K2P cases in R3 and R5.

The #link("../zksparql-circuit-method/#sec-circ-soundness")[soundness and completeness] arguments
still need formal derivations, published analysis of the Schnorr variant, the hash-based
signature with $P$ and Poseidon2, and justification of the collision reductions and
their primitive assumptions. Further evidence concerns hiding of the signed message
and each `D.Commit` construction, the ECDSA reduction for P-256, and the link between
the signed quads and Convert Payload steps 1–3 with the Table 1 row 8a context copies.
Under open issuers, CI6 also covers configuration, conversion and canonical labels
for a holder acting as issuer. The service decides on that issuer at step 14.

- The open circuit cases cover C4 admission for each configuration, C5
  distinctness for revealed K2P, K4 and K5, and `S.KeyValid` under K1.
- For C11, the outstanding cases cover holder and status checks under K1 and K2,
  independent checks under both direct ACIR hash choices and freshness under K4 and K5.
- Completeness evidence for V1, V4, V5, V9, V12 and V16 calls for credentials meeting
  #link("../zk-merkle-cryptosuite/#req-mrk-29")[MRK-29] and #link("../zk-merkle-cryptosuite/#req-mrk-30")[MRK-30],
  with `verified` true under #link("../zk-merkle-cryptosuite/#req-mrk-44")[MRK-44] and admission by Build Input Dataset.

Holder binding under K4 and K5 is refused
(#link("../zksparql-circuit-method/#req-circ-46")[CIRC-46], #link("../zksparql-circuit-method/#req-circ-49")[CIRC-49]). Admitting it in a later release
needs an amendment of #link("../zksparql-answers/#req-vcq-chk-3")[VCQ-CHK-3] in
Answers that admits, for each distinct holder key in scope, method-declared evidence
of knowledge of one preimage of that key in a proof bound to the whole request, with the
secret input and the witness of Create Answer Presentation, the confidentiality of that
evidence under #link("../zksparql-answers/#req-vcq-mod-1")[VCQ-MOD-1], including the
ability to answer later requests that a prover given the secret keeps, and its error bound.
The circuit method would then need a key encoding that identifies such a key under
`sec:Multikey`\; an extraction premise of the backend for a prover that has seen simulated
proofs, stated with freshness of the verification key and the public inputs and with the
extraction error, and concluding only about the producer of the first proof for a fresh
request\; a premise that the holder draws the secret uniformly from the nonzero field
elements and keeps it private, and a K4 control for the accepted holder key
datatype `sec:multibase` and rejection of other datatypes.
