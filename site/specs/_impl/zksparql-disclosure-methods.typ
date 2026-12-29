== Disclosure Proof Methods for SPARQL Query Answers

=== From Appendix A (Test vectors): the planned set of test vectors

At `4b18f3d58` the #link("https://w3id.org/sparq/vcq/vectors/index.json")[vector index]
lists the #link("../zksparql-answers/#req-vcq-mth-7")[VCQ-MTH-7] set for both methods as unpublished.
For each configuration the plan includes a JSON-LD request and credentials,
one accepted exchange with intermediate values from the document or view hashes
to the method proof, and a rejection for each failing step of the
#link("../zksparql-disclosure-methods/#sec-disc-algorithms")[algorithms] and each binding row of Table 6.

- *Signature modes.* Expect `revealed` for full disclosure and selective `ecdsa-sd-2023`, and `hidden` for selective `bbs-2023`. Reject a mismatched entry or presentation mode and any `revealedSignature` records.
- *Queries.* The cases for #link("../zksparql-disclosure-methods/#req-disc-3")[DISC-3]
  include `ASK {}`, `ASK { ?s ?p ?o }` and a correlated `FILTER EXISTS`.
  For a `FILTER` over literals of an unrecognized datatype, only the specified
  answer passes. Full disclosure accepts only `false` for
  `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ASK { FILTER("NaN"^^xsd:double = "NaN"^^xsd:double) }`.
- *Selection and reuse.* The plan covers holders of secured views under both
  selective disclosure suites, `bbs-2023` presentation headers bound to the
  request digest and the first Create error for two `bbs-2023` credentials of
  one issuer with and without a plan. A required header mismatch gives
  `RESULT_NOT_PROVABLE_ERROR` at Create step 8 and in direct `Prove`.
  Codes L and N of Table 7 cover recurring values across presentations and reuse
  of full credentials and `ecdsa-sd-2023` views under compatible requests.
- *Consistency.* Both full disclosure suites cover language-tag normalization.
  Expect the #link("../zksparql-answers/#sec-profile-rdfc")[RDFC profile] to accept
  canonical signing input and refuse inconsistent input at step 3.
  For #link("../zksparql-disclosure-methods/#req-disc-17")[DISC-17], expect `Order`
  to refuse inconsistent signed messages in full disclosure.
  Under #link("../zksparql-disclosure-methods/#req-disc-22")[DISC-22], equivalent
  request spellings with equal canonical N-Quads give the same `Verify` decision.
- *Frames and commitments.* Expect `Parse` to accept valid byte encodings and
  reject invalid number spellings in either array. Salt cases cover failure
  of an agreed commitment and a retry during random selection.
- *Limits.* Expect rejection before `Parse` one byte above the Table 6 row 12
  limit. For `ASK { ?s <urn:p> ?x . ?t <urn:p> ?y . FILTER(?s = ?t) }` on
  65 default-graph triples with predicate `<urn:p>` and distinct subjects, the
  basic graph pattern returns 4,225 solutions. Under
  #link("../zksparql-disclosure-methods/#req-disc-23")[DISC-23], Create step 8
  raises `PROOF_CREATION_ERROR` and `Verify` step 8 fails. Cases for
  #link("../zksparql-disclosure-methods/#req-disc-10")[DISC-10] expect the same
  reference labeling, traversal and counts for rows 10 and 11 across internal
  blank node labels and member orders.
- *Derived proofs.* The #link("../zksparql-disclosure-methods/#req-disc-21")[DISC-21]
  vectors include the #link("../zksparql-answers/#sec-profile-sd")[`ecdsa-sd-2023` proof-scoped key]
  cases from the Issuance row in the Answers chapter.
  The label map in Examples 25 and 26 of
  #link("../zksparql-disclosure-methods/#ref-VC-DI-BBS")[\[VC-DI-BBS\]] has
  Concise Binary Object Representation (CBOR) bytes `a2 00 00 01 02`. It maps `c14n0` to `b0` and `c14n1` to `b2`.

=== From Appendix A (Test vectors): the tests of the implementation

Full disclosure (FD) and selective disclosure (SD) use N-Quads for RDF fixtures. `answers.rs` uses local requests and presentations.

#table(
  columns: (1.5fr, 3.2fr),
  table.header[Test file and subject][What it asserts],
  [`vectors.rs`, derived proofs], [Two published examples each from
    #link("../zksparql-disclosure-methods/#ref-VC-DI-ECDSA")[\[VC-DI-ECDSA\]] and #link("../zksparql-disclosure-methods/#ref-VC-DI-BBS")[\[VC-DI-BBS\]].
    Expect verification of the published proofs, including the `bbs-2023` presentation
    header, and rejection of invalid proof components.],
  [`vectors.rs`, signing input], [For both registered FD suites and local ML-DSA-44, the signature
    verifies over the two hashes, the second taken over canonical N-Quads with the escapes
    of #link("../zksparql-disclosure-methods/#ref-RDF-CANON")[\[RDF-CANON\]].],
  [`answers.rs`, exchange], [The three RDFC suites and two selective suites pass their respective exchanges.
    Expect rejection for inconsistent literals, proofs, commitments, results or keys.
    The `bbs-2023` cases also cover rejection of challenge mismatches.],
  [`answers.rs`, absence], [Under `ecdsa-sd-2023`, queries with `NOT EXISTS`, `MINUS`,
    `OPTIONAL` and aggregates, and a query that is false over the views, are refused.],
  [`answers.rs`, P-256], [FD on the published credential matches the commitment from development replay (`ZkVm::development()`). The runner case expects `BackendUnavailable`.],
  [`issuance.rs`], [Full disclosure and development replay agree on commitments for seven suites.
    Both reject invalid documents and proofs.],
)

Table 8 covers `proof-methods/answers/tests` on 16 December 2026 (`4b18f3d58`).

=== Implementation status

This non-normative section covers `proof-methods/answers` at `4b18f3d58`.
See #link(<impl-answers-method-specs>)[Appendix F] for shared request processing.

#table(
  columns: (1.4fr, 3.2fr),
  table.header[Part of this specification][In the implementation],
  [Local offers], [The adapter uses v1 method IRIs, one offer per method and suite, and distinct verification method IRIs.
    The digest binds each issuer key to its suite and covers `disclosure`, `mode`, `parameters`,
    `profile`, `resultKind` and `suite`. Verification compares the presentation’s kind with
    the declaration. The #link("../zksparql-disclosure-methods/#req-disc-9")[DISC-9] format has five required fields.],
  [#link("../zksparql-disclosure-methods/#sec-disc-proof")[Credentials and frame]], [The outer fields are `request_digest` and `dataset`. The dataset contains `credentials` and `salt`. The digest and salt are 32-byte arrays.
    Each credential has two strings, `document` and `proof_config`, and a `signature` byte array.
    For RDF, `document` holds document or view N-Quads and `proof_config` holds configuration N-Quads.
    For ES256 the strings hold the encoded payload and protected header of the JSON Web Signature (JWS).
    The adapter verifies the original segments and expands the JSON-LD payload. General JSON-LD conversion remains pending.],
  [Full disclosure], [The exported entry points for the internal `Reevaluation::Full` variant are `FullDisclosure` (`eddsa-rdfc-2022`),
    `FullDisclosureEcdsa` (P-256 `ecdsa-rdfc-2019`), `FullDisclosureMlDsa44` (`mldsa44-rdfc-2024`),
    `FullDisclosureVcJwt` (`vc+jwt` ES256), `FullDisclosureMerkle` (`eddsa-sha256-merkle-2026`),
    `FullDisclosureEcdsaSd` (`ecdsa-sd-2023`) and `FullDisclosureBbs` (baseline `bbs-2023`).
    The last two derive proofs over all available statements. Six give exact answers, including BBS.],
  [Selective disclosure], [The internal `Reevaluation::Selective` variant has two exported entry points,
    `SelectiveDisclosure` (`ecdsa-sd-2023`) and `SelectiveDisclosureBbs` (baseline `bbs-2023`).
    For both and for `FullDisclosureEcdsaSd`, evidence covers contained positive ASK answered `true`.],
  [#link("../zksparql-disclosure-methods/#sec-disc-hash")[In-proof hash]], [SHA-256 only.],
  [#link("../zksparql-disclosure-methods/#sec-disc-names")[Graph names and labels]], [Graph names use Poseidon2 on the request digest and index.
    Blank node labels count credentials from 1.],
  [Result comparison], [The verifier compares the typed answer for equality. It sorts recomputed SELECT rows lexicographically by optional term strings and preserves variable order. Canonical comparison was pending at that date.],
)

Table 9 compares the 16 December 2026 implementation with the draft.

At sparq revision `941bc2de2`:

- Recognized datatypes (#link("../zksparql-answers/#req-vcq-ans-7")[VCQ-ANS-7]): both
  methods evaluate the query with the general SPARQL engine `sparq-engine`, which compares
  datatypes outside that set (#link(<impl-answers-code-status>)[code status of
  Answers]).
- Conformance to #link("../zksparql-disclosure-methods/#req-disc-10")[DISC-10],
  Table 6 row 13 and #link("../zksparql-disclosure-methods/#req-disc-23")[DISC-23] remains unestablished.
- #link("../zksparql-disclosure-methods/#req-disc-21")[DISC-21]: the `bbs-2023` code (`zk/sparql-evaluator/model`, module
  `authenticated_rdf::sd`) uses the BBS module of `sparq-zkrdf`, which follows
  draft-irtf-cfrg-bbs-signatures-15.

Since `ad7ad1c61` full disclosure uses `urn:sparq:vcq:method:full-disclosure:v4` and frames
the dataset string of #link("../zksparql-zkvm-method/#req-zkvm-15")[ZKVM-15] step 3. The verifier takes the credentials in the
order of the commitment and gives SELECT rows in the canonical row order of
#link("../zksparql-answers/#sec-canonical-result")[Answers].
