== Disclosure Proof Methods for SPARQL Query Answers

=== From Appendix A (Test vectors): the planned set of test vectors

The planned set has, for each configuration: a query
request and credentials as JSON-LD\; one accepted exchange with every intermediate value,
from the document hashes or view hashes to the method proof\; one rejection for each
failing step of each algorithm of #link("../zksparql-disclosure-methods/#sec-disc-algorithms")[Algorithms] and each binding row of Table 6\;
and, for `bbs-2023`, a derived proof whose presentation header is a request digest.
It also includes the queries `ASK {}` and `ASK { ?s ?p ?o }` and a correlated
`FILTER EXISTS` for #link("../zksparql-disclosure-methods/#req-disc-3")[DISC-3], two holders that hold only a secured view, one
under each selective disclosure suite and the `bbs-2023` view with the header $h$, an
agreed commitment with an all-zero salt next to a random draw that needs a second draw,
two `bbs-2023` credentials of one issuer with and without a plan, with the first error
of Create, a held `bbs-2023` view whose presentation header is the digest of an earlier
request, refused with `RESULT_NOT_PROVABLE_ERROR` at Create step 8 and by a direct
`Prove`, one frame submitted with both booleans for a
`FILTER` over literals of an unrecognized datatype, of which only the specified result
is accepted, and, as a recognized-datatype case, one frame submitted with both booleans for
`PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ASK { FILTER("NaN"^^xsd:double = "NaN"^^xsd:double) }`,
of which only `false` passes full disclosure. For codes L and N of Table 7 it includes paired presentations of each
configuration showing which values recur, and a test that reuses a full credential or
an `ecdsa-sd-2023` view under a second compatible request. For both full disclosure
suites it includes a credential whose JSON carries the language tag `en-US`, signed over
`@en-US` and refused at step 3 of #link("../zksparql-answers/#sec-profile-rdfc")[`sec-profile-rdfc`], and a control with the same
JSON signed over `@en-us` and accepted. #link("../zksparql-disclosure-methods/#req-disc-17")[DISC-17] is tested by passing `Order`
that control with one byte of its issuer record's `signedMessage` changed. `Parse`
refuses `1e0`, `1.0` and `-0` in either byte array, with `1` and `0` as controls.

At `4b18f3d58` the #link("https://w3id.org/sparq/vcq/vectors/index.json")[vector index]
lists the #link("../zksparql-answers/#req-vcq-mth-7")[VCQ-MTH-7] set for both methods as unpublished.
The planned set also covers two JSON
spellings of one request with equal canonical N-Quads, which give the same `Verify`
outcome (#link("../zksparql-disclosure-methods/#req-disc-22")[DISC-22])\; a frame one byte above row 12 of Table 6,
rejected before `Parse`\; the query `ASK { ?s <urn:p> ?x . ?t <urn:p> ?y . FILTER(?s = ?t) }`
over a default graph with 65 triples of predicate `<urn:p>` and distinct subjects, whose
basic graph pattern returns 4,225 solutions under
#link("../zksparql-disclosure-methods/#req-disc-23")[DISC-23], so that Create step 8 raises
`PROOF_CREATION_ERROR` and `Verify` step 8 fails\; a credential given as JSON-LD whose
counts in rows 10 and 11 depend on the order of
#link("../zksparql-disclosure-methods/#req-disc-10")[DISC-10], with its reference labeling,
the expected traversal and both counts, checked with other internal blank node labels,
and the same credential with two members expanding to one property in either member
order, which gives the same reference labels, traversal and counts\; an
`ecdsa-sd-2023` derived proof whose proof-scoped key component has 35 bytes, accepted, next
to one whose component has 36 bytes, rejected
(#link("../zksparql-disclosure-methods/#req-disc-21")[DISC-21])\; and the label map of
Examples 25 and 26 of #link("../zksparql-disclosure-methods/#ref-VC-DI-BBS")[\[VC-DI-BBS\]],
whose CBOR bytes `a2 00 00 01 02` decode to `c14n0` mapped to `b0` and `c14n1` mapped to
`b2`.

=== From Appendix A (Test vectors): the tests of the implementation

Full disclosure (FD) and selective disclosure (SD) use N-Quads for RDF fixtures. `answers.rs` uses local requests and presentations.

#table(
  columns: (1.5fr, 3.2fr),
  table.header[Test file and subject][What it asserts],
  [`vectors.rs`, derived proofs], [For two published examples of each of
    #link("../zksparql-disclosure-methods/#ref-VC-DI-ECDSA")[\[VC-DI-ECDSA\]] and #link("../zksparql-disclosure-methods/#ref-VC-DI-BBS")[\[VC-DI-BBS\]]: the published derived proof verifies, under
    `bbs-2023` with its published presentation header, and a change to each of its
    components is rejected.],
  [`vectors.rs`, signing input], [For both registered FD suites and local ML-DSA-44, the signature
    verifies over the two hashes, the second taken over canonical N-Quads with the escapes
    of #link("../zksparql-disclosure-methods/#ref-RDF-CANON")[\[RDF-CANON\]].],
  [`answers.rs`, exchange], [The three RDFC suites and two selective suites pass their respective exchanges. Changed literals,
    proof values, commitments, results or keys fail. A new challenge invalidates a `bbs-2023` proof.],
  [`answers.rs`, absence], [Under `ecdsa-sd-2023`, queries with `NOT EXISTS`, `MINUS`,
    `OPTIONAL` and aggregates, and a query that is false over the views, are refused.],
  [`answers.rs`, P-256], [FD on the published credential matches the commitment from development replay (`ZkVm::development()`). The runner case expects `BackendUnavailable`.],
  [`issuance.rs`], [Full disclosure and development replay agree on commitments for seven suites.
    Each rejects changed documents and proofs.],
)

Table 8 covers `proof-methods/answers/tests` on 16 December 2026 (`4b18f3d58`).

=== From Appendix B (Implementation status)

This non-normative section covers `proof-methods/answers` at `4b18f3d58`.
See #link(<impl-answers-method-specs>)[Appendix F] for shared request processing.

#table(
  columns: (1.4fr, 3.2fr),
  table.header[Part of this specification][In the implementation],
  [Local offers], [The adapter uses v1 method IRIs, one offer per method and suite, and distinct verification method IRIs.
    The digest binds each issuer key to its suite and covers `disclosure`, `mode`, `parameters`,
    `profile`, `resultKind` and `suite`. Verification compares the presentation’s kind with
    the declaration. The v2 #link("../zksparql-disclosure-methods/#req-disc-9")[DISC-9] format has five required fields.],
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
  [Result comparison], [The verifier compares the typed answer for equality. It sorts recomputed SELECT rows lexicographically by optional term strings and preserves variable order. Canonical comparison remains pending.],
)

Table 9 compares the 16 December 2026 implementation with the draft.

At sparq revision `941bc2de2`:

- Recognized datatypes (#link("../zksparql-answers/#req-vcq-ans-7")[VCQ-ANS-7]): both
  methods evaluate the query with the general SPARQL engine `sparq-engine`, which compares
  datatypes outside that set (#link(<impl-answers-code-status>)[code status of the main
  specification]).
- Conformance to #link("../zksparql-disclosure-methods/#req-disc-10")[DISC-10],
  Table 6 row 13 and #link("../zksparql-disclosure-methods/#req-disc-23")[DISC-23] remains unestablished.
- #link("../zksparql-disclosure-methods/#req-disc-21")[DISC-21]: the `bbs-2023` code (`zk/sparql-evaluator/model`, module
  `authenticated_rdf::sd`) uses the BBS module of `sparq-zkrdf`, which follows
  draft-irtf-cfrg-bbs-signatures-15.
