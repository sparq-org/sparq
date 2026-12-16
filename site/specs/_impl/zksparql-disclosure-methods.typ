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

At sparq revision `941bc2de2` no vectors in the form of this specification, keyed to
requirement identifiers, are published at the vector location of the vocabulary
(`site/public/ns/vcq/vectors/`), so neither method yet provides the test vectors of
#link("../zksparql-answers/#req-vcq-mth-7")[VCQ-MTH-7]. The planned set adds: two JSON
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
`b2`. The file `index.json` at the vector location gives the status of each set.

=== From Appendix A (Test vectors): the tests of the implementation

All tests read credentials as N-Quads, and those of `answers.rs` use the implementation's
local request and presentation.

#table(
  columns: (1.5fr, 3.2fr),
  table.header[Test file and subject][What it asserts],
  [`vectors.rs`, derived proofs], [For two published examples of each of
    #link("../zksparql-disclosure-methods/#ref-VC-DI-ECDSA")[\[VC-DI-ECDSA\]] and #link("../zksparql-disclosure-methods/#ref-VC-DI-BBS")[\[VC-DI-BBS\]]: the published derived proof verifies, under
    `bbs-2023` with its published presentation header, and a change to each of its
    components is rejected.],
  [`vectors.rs`, signing input], [For both full disclosure suites, the signature
    verifies over the two hashes, the second taken over canonical N-Quads with the escapes
    of #link("../zksparql-disclosure-methods/#ref-RDF-CANON")[\[RDF-CANON\]].],
  [`answers.rs`, exchange], [The four SHA-256 configurations are accepted for a supported
    query. A
    changed literal, proof value, commitment or result, and a request with other keys, are
    rejected. Under `bbs-2023`, a derived proof made for one request is
    rejected for a request with another challenge.],
  [`answers.rs`, absence], [Under `ecdsa-sd-2023`, queries with `NOT EXISTS`, `MINUS`,
    `OPTIONAL` and aggregates, and a query that is false over the views, are refused.],
  [`answers.rs`, P-256 credential], [A published `ecdsa-rdfc-2019` credential, as N-Quads, is
    accepted by full disclosure, and its commitment equals the one that the zkVM method's
    relation computes outside its proof system.],
)

Table 8 of the disclosure document (long form): the tests in `proof-methods/answers/tests` at commit `93c687c`.

=== From Appendix B (Implementation status)

This section is non-normative. It describes `proof-methods/answers` at commit `93c687c` on
13 December 2026. The work on Compute Request Digest that the sparq implementations share
is noted in the part on the main specification above, under
#link(<impl-answers-method-specs>)[From Appendix F, Proof method specifications].

#table(
  columns: (1.4fr, 3.2fr),
  table.header[Part of this specification][In the implementation],
  [Request, presentation and entry], [A local typed request and presentation. A request can
    offer one method once per cryptosuite, the presentation names the cryptosuite, and a
    repeated verification method IRI is refused. The five required members of `parameters`
    are as specified.],
  [Disclosed credentials (#link("../zksparql-disclosure-methods/#sec-disc-proof")[Proof representation])], [For every configuration a record of three
    members: the N-Quads of the credential or view, the N-Quads of the proof configuration,
    and the bytes of the signature or of the derived proof value. The JSON-LD form and its
    conversion are pending.],
  [Disclosure frame (#link("../zksparql-disclosure-methods/#sec-disc-proof")[Proof representation])], [The two outer objects and the two byte arrays, as
    specified.],
  [Configurations (Table 2)], [The four SHA-256 configurations. An `ecdsa-rdfc-2019` key
    is a P-256 key.],

  [#link("../zksparql-disclosure-methods/#sec-disc-hash")[In-proof hash]], [The code implements only the SHA-256 value of the
    in-proof hash.],
  [Graph names and labels (#link("../zksparql-disclosure-methods/#sec-disc-names")[GraphName and blank node labels])], [Other labels than specified: a graph name
    derived from a hash of the request digest and the index, and blank node labels that
    count credentials from 1.],
  [Result comparison], [Typed values, with the rows of a SELECT result sorted by the text
    form of their terms. The canonical result of the main specification is pending.],
)

Table 9 of the disclosure document (long form): the implementation and this specification.

At sparq revision `941bc2de2`:

- Recognized datatypes (#link("../zksparql-answers/#req-vcq-ans-7")[VCQ-ANS-7]): both
  methods evaluate the query with the general SPARQL engine `sparq-engine`, which compares
  datatypes outside that set (#link(<impl-answers-code-status>)[code status of the main
  specification]).
- Permutation order of #link("../zksparql-disclosure-methods/#req-disc-10")[DISC-10]: whether the canonicalizer counts
  permutations in that order has not been checked.
- Method IRIs: the code uses the `v1` IRIs of the earlier drafts, not the `v2` IRIs of
  Table 1.
- Row 13 of Table 6 and #link("../zksparql-disclosure-methods/#req-disc-23")[DISC-23]: the
  evaluation counts no solutions.
- #link("../zksparql-disclosure-methods/#req-disc-21")[DISC-21]: the `bbs-2023` code (`zk/sparql-evaluator/model`, module
  `authenticated_rdf::sd`) uses the BBS module of `sparq-zkrdf`, which follows
  draft-irtf-cfrg-bbs-signatures-15.
