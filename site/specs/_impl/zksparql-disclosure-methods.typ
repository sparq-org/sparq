== Disclosure Proof Methods for SPARQL Query Answers

=== From Appendix A (Test vectors), Issue 4: the planned set of test vectors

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
`Prove`, and, once Issue 7 closes, one frame submitted with both booleans for a
`FILTER` over literals of an unrecognized datatype, of which only the specified result
is accepted. For codes L and N of Table 7 it includes paired presentations of each
configuration showing which values recur, and a test that reuses a full credential or
an `ecdsa-sd-2023` view under a second compatible request. For both full disclosure
suites it includes a credential whose JSON carries the language tag `en-US`, signed over
`@en-US` and refused at step 3 of #link("../zksparql-answers/#sec-profile-rdfc")[`sec-profile-rdfc`], and a control with the same
JSON signed over `@en-us` and accepted. #link("../zksparql-disclosure-methods/#req-disc-17")[DISC-17] is tested by passing `Order`
that control with one byte of its issuer record's `signedMessage` changed. `Parse`
refuses `1e0`, `1.0` and `-0` in either byte array, with `1` and `0` as controls.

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
