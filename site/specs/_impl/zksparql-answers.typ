// Implementation material moved from zksparql-answers.typ (modularisation round 1, X34 P1).
// Plain Typst body text, included by zksparql-implementation-report.typ.

== SPARQL Query Answers over Verifiable Credentials

=== From Appendix C, Test-vector index (#link("../zksparql-answers/#sec-vectors")[sec-vectors])

Test vectors are files, each keyed to the requirement identifiers that it exercises.
The SHACL shapes of the main specification
(#link("../zksparql-answers/#sec-shapes")[A.6 Shapes]), with the vocabulary, are normative
for the structure of the nodes of type `vcq:QueryRequest` and `vcq:QueryAnswerPresentation`,
and vector files that contain requests or presentations exercise those shapes. An
implementation report lists the vectors that it passes per requirement identifier. The file
`index.json` at the vector location gives each set's files and status: two published files
hold part of the Evaluation set (`zksparql-answers-evaluation.json`, the first nine queries on
recognized datatypes written below) and part of the Result forms set
(`zksparql-answers-result-forms.json`, the `ORDER BY ?x` rows and the `vars` of
`SELECT ?x ?y ?x`); the other sets have no file yet. Each query of the Evaluation and Result
forms rows that uses `xsd:` has the prologue `PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>`,
which the `prefixes` member of each published vector of such a query gives.

#table(
  columns: (1.3fr, 2.7fr, 1.2fr),
  table.header[Set][Content][Exercises],
  [Request digest], [Requests as bytes with their digests], [#link("../zksparql-answers/#req-vcq-alg-2")[VCQ-ALG-2]],
  [Request validation], [Expected decisions and error types for property placement,
    Unicode surrogate handling, SPARQL versions, member names and Multikey identifiers.
    The cases include complete requests for each issuer policy illustrated in
    #link("../zksparql-answers/#sec-examples")[Appendix B]. Expect acceptance of valid
    `DataIntegrityRdfc` terms and `MALFORMED_REQUEST_ERROR` for invalid profile spellings. For
    #link("../zksparql-answers/#req-vcq-req-25")[VCQ-REQ-25]:
    `SELECT DISTINCT ?x WHERE { ?x <urn:p> ?y } ORDER BY ?y`, refused with
    `INVALID_QUERY_ERROR`, beside the same query with `ORDER BY ?x`\;
    `SELECT DISTINCT * WHERE { ?s ?p ?o } ORDER BY ?s` and
    `SELECT DISTINCT (STR(?x) AS ?k) WHERE { ?x <urn:p> ?y } ORDER BY ?k`, valid\; the latter
    with `ORDER BY ?x`, refused], [groups DOC and REQ],
  [Entry listing], [The ASK request for #link("../zksparql-zkvm-method/#sec-zkvm-suite-registry")[zkVM suite 0]
    (`eddsa-rdfc-2022`) uses listed keys and offers hidden and revealed modes
    without `inputCommitment`. Expect the verifier service to withhold the entry
    if its verifier component lacks support for either mode. With support for
    both, the service may list the admitted entry],
    [#link("../zksparql-answers/#req-vcq-req-15")[VCQ-REQ-15]],
  [Evaluation], [Valid requests with their answers over given credentials, among them an
    `IRI` call on a relative string without `BASE`, which leaves its variable unbound.
    For the recognized datatypes:
    `ASK { FILTER(!("A"^^<urn:example:t> = "B"^^<urn:example:t>)) }`, `false`: the comparison
    raises an expression error, so the filter removes the solution and ASK returns false\;
    `ASK { FILTER("A"^^<urn:example:t> = "A"^^<urn:example:t>) }`,
    `true`\; `ASK { FILTER(!("1"^^xsd:integer = "a")) }`, `true`\;
    `ASK { FILTER(!("x"^^xsd:integer = "1"^^xsd:integer)) }`, `false` (ill-typed)\;
    `ASK { FILTER("1"^^xsd:int = "1.0"^^xsd:decimal) }`, `true`\;
    `ASK { FILTER("NaN"^^xsd:double = "NaN"^^xsd:double) }`, `false`, beside
    `ASK { FILTER("NaN"^^xsd:double != "NaN"^^xsd:double) }` and
    `ASK { FILTER(sameTerm("NaN"^^xsd:double, "NaN"^^xsd:double)) }`, both `true`\;
    `ASK { FILTER(!("a"@en < "b"@en)) }`, `false` (no ordering case)\;
    `ASK { BIND(TRIPLE(<urn:s>, <urn:p>, "NaN"^^xsd:double) AS ?t) FILTER(?t = ?t) }`,
    `false`, beside the same query with `?t != ?t` and with `sameTerm(?t, ?t)`, both `true`\;
    and one vector per recognized datatype for `=` between different terms],
    [#link("../zksparql-answers/#req-vcq-req-5")[VCQ-REQ-5], #link("../zksparql-answers/#req-vcq-ans-7")[VCQ-ANS-7]],
  [Issuance], [One credential per issuance profile, with its credential graph and issuer
    record, among them under `ecdsa-rdfc-2019` with P-256 and with P-384, each with
    its canonical proof configuration and both hashes, and under `eddsa-jcs-2022` one whose proof context is a proper prefix of
    the document's, with its payload and signed message. A `@json` value written
    `"<\/script>"` and `"</script>"`, both with the lexical form `"</script>"`, beside an
    `rdf:JSON` value object keeping `"\u003c/script>"`, each graph equal to the signed quads
    and to the shortcut's graph. Refusal cases cover triple terms, base directions,
    `rdf:dirLangString`, invalid language tags, context availability, digest
    agreement and the `eddsa-jcs-2022` proof context. The same decisions apply
    through the quads shortcut. Expect `en-US` to normalize to `en-us`.
    For `ecdsa-sd-2023` and `bbs-2023` the view cases cover disclosure of root
    type and issuer, the resulting quads and rejection of invalid proof graphs.
    Expect acceptance of zoned `created` values with `Z` or a numeric offset and
    refusal of unzoned values. For #link("../zksparql-answers/#sec-profile-jose")[JOSE and COSE envelopes],
    expect refusal for invalid headers, duplicate members, disallowed claims and
    inconsistent expiry times. Key selection covers ineligible trust-list entries.
    For the `ecdsa-sd-2023` proof-scoped key component, expect acceptance at
    35 bytes and refusal at 36 bytes], [group ISS],
  [Result forms], [Canonical results for the three query forms, with rows in canonical
    order, among them, in every input order, the rows of
    `SELECT ?rank ?x WHERE { VALUES (?rank ?x) { (2 "1.00000001"^^xsd:decimal) (0 "+1.00000002"^^xsd:decimal) (1 "1.0"^^xsd:float) } } ORDER BY ?x`
    in the order of the ranks 1, 2 and 0, one vector per literal group of the value order,
    `rdf:langString` included, and one for triple terms, the rows
    `<https://example.org/z>` and `<https://example.org/é>` in either order, `z` first,
    `SELECT ?x ?y ?x WHERE { ?x <urn:p> ?y }` over one triple with `vars` `["x","y"]`, a
    result graph with an
    `rdf:JSON` literal, and CONSTRUCT results with the language tags `en-US` and `en-us`
    and identical bytes. Error cases cover empty node objects and invalid node
    metadata in direct result checks. Contained
    results for `SELECT DISTINCT ?s {?s ?p ?o} LIMIT 1`, accepted, and
    `ASK {?s ?p ?o} GROUP BY ?s HAVING (COUNT(*) = 1)`, refused. A view query with
    `FILTER(isIRI(?x))`, outside the monotone fragment, which a method over views refuses],
    [#link("../zksparql-answers/#req-vcq-alg-10")[VCQ-ALG-10], #link("../zksparql-answers/#req-vcq-pre-3")[VCQ-PRE-3], #link("../zksparql-answers/#req-vcq-ans-2")[VCQ-ANS-2]],
  [Status], [Expect acceptance of implicit and explicit one-bit `statusSize` values
    and refusal for invalid types or multiplicity], [#link("../zksparql-answers/#req-vcq-chk-4")[VCQ-CHK-4]],
  [Validity], [For `validFrom` and `validUntil`, expect acceptance of `Z` and numeric
    offsets and refusal for missing zones or incorrect datatypes. For JOSE expiry
    at `validityTime`, expect `CREDENTIAL_CHECK_FAILED_ERROR` at Create step 7.
    The control expiring one second later passes],
    [#link("../zksparql-answers/#req-vcq-chk-7")[VCQ-CHK-7]],
  [String comparison], [Unicode normalization and language-tag case in requests
    and results], [#link("../zksparql-answers/#req-vcq-doc-11")[VCQ-DOC-11]],
  [Revealed records], [Accepted and rejected record sequences for each issuer
    policy. The `DataIntegrityRdfc` cases expect `REVEALED_SIGNATURE_ERROR` for an invalid profile spelling],
    [#link("../zksparql-answers/#req-vcq-pre-5")[VCQ-PRE-5], #link("../zksparql-answers/#req-vcq-pre-6")[VCQ-PRE-6]],
  [Verification order], [The first error in single and combined failure cases
    covering CONSTRUCT result graphs, node metadata, presentation types, request
    digest agreement and property placement], [#link("../zksparql-answers/#req-vcq-alg-11")[VCQ-ALG-11], #link("../zksparql-answers/#req-vcq-doc-13")[VCQ-DOC-13]],
  [Creation order], [Error precedence for result size and commitment checks, empty
    CONSTRUCT results, evaluation failures, credential exclusions at steps 8 and
    12 and declined consent. Direct `Prove` covers `ASK {?s ?p ?o}` over one
    credential. Expect proof for `true` and failure for an incorrect answer.
    For methods with procedure cases, expect `PROOF_CREATION_ERROR` for a result
    mismatch and `RESULT_NOT_PROVABLE_ERROR` for a listed exclusion. Build rejects
    duplicate credentials across P-256 and P-384 issuance with
    `CREDENTIAL_NOT_ADMITTED_ERROR`. For #link("../zksparql-disclosure-methods/#tab-limits")[full disclosure]
    in `disclosed` mode, one credential passes the count check. With zero
    credentials, Build step 3 raises `BOUND_EXCEEDED_ERROR` before
    `decide`], [#link("../zksparql-answers/#req-vcq-alg-5")[VCQ-ALG-5], #link("../zksparql-answers/#req-vcq-alg-6")[VCQ-ALG-6], #link("../zksparql-answers/#req-vcq-ans-6")[VCQ-ANS-6], #link("../zksparql-answers/#req-vcq-dat-5")[VCQ-DAT-5]],
  [Acceptance], [Sequences of Accept calls with clock readings and outcomes, among them a
    window that ends between step 5 of Verify and Accept],
    [#link("../zksparql-answers/#req-vcq-alg-13")[VCQ-ALG-13]],
)

Table 12: the sets of test vectors.

No set yet covers `reuseMode` or the in-proof hash registry.

=== From Appendix F, Proof method specifications (#link("../zksparql-answers/#sec-method-specs")[sec-method-specs]) <impl-answers-method-specs>

Implementing #link("../zksparql-answers/#sec-alg-digest")[Compute Request Digest] remains work for all sparq implementations.

=== Code status of the decisions of 16 December 2026 <impl-answers-code-status>

At sparq revision `941bc2de2`:

- The vocabulary, JSON-LD context and shapes cover `reuseMode`. Request and
  presentation support remains pending.
- Recognized datatypes (#link("../zksparql-answers/#req-vcq-ans-7")[VCQ-ANS-7]): the general
  SPARQL engine `sparq-engine` compares `xsd:dateTimeStamp` literals by value and two
  literals of any other XSD datatype with the same IRI by their lexical forms, so an
  evaluator built on it does not implement VCQ-ANS-7.
- Value order (#link("../zksparql-answers/#req-vcq-alg-10")[VCQ-ALG-10]): the proof method
  implementations of the `rdf:langString` group and of the componentwise order of triple
  terms have not been checked\; the evaluator model `zk/sparql-evaluator/model` refuses
  triple terms.
- Monotone fragment (Definition 5, #link("../zksparql-answers/#req-vcq-ans-2")[VCQ-ANS-2]):
  the selective-disclosure code (`zk/sparql-evaluator/model`, module `authenticated_rdf::sd`)
  admits filter expressions over variables, IRIs and literals with `=`, `<`, `>`, `<=`,
  `>=`, `&&` and `||`, and refuses `!=` and `!`.
- #link("../zksparql-answers/#sec-profile-jose")[JOSE and COSE envelopes].
  Evidence covers `vc+jwt` with ES256. Support for `vc+cose`, EdDSA and ES384
  remains pending. Conformance to the claims rules and the expiry check of
  #link("../zksparql-answers/#req-vcq-chk-7")[VCQ-CHK-7] remains unestablished.
