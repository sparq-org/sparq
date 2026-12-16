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
  [Request validation], [Requests that break one requirement each, with the error type,
    among them a known term in another object, an escaped unpaired surrogate and
    `VERSION "1.1"`, each beside a valid control: the term in its permitted object, a valid
    surrogate pair and `VERSION "1.2"`. A document with an unmapped member name, beside a
    request with a Multikey `id` as control, and a Multikey `id` written as a compact IRI that
    expansion changes, refused. One complete request per form of issuer policy, written out
    from #link("../zksparql-answers/#sec-examples")[Appendix B] with no value shortened, each
    naming `DataIntegrityRdfc` by its term, valid, beside the same with its full IRI, refused
    with `MALFORMED_REQUEST_ERROR`. For
    #link("../zksparql-answers/#req-vcq-req-25")[VCQ-REQ-25]:
    `SELECT DISTINCT ?x WHERE { ?x <urn:p> ?y } ORDER BY ?y`, refused with
    `INVALID_QUERY_ERROR`, beside the same query with `ORDER BY ?x`\;
    `SELECT DISTINCT * WHERE { ?s ?p ?o } ORDER BY ?s` and
    `SELECT DISTINCT (STR(?x) AS ?k) WHERE { ?x <urn:p> ?y } ORDER BY ?k`, valid\; the latter
    with `ORDER BY ?x`, refused], [groups DOC and REQ],
  [Entry listing], [For one ASK request in hidden and revealed mode and one entry, which
    Validate and Admit accept, a verifier service whose component has revealed ASK and hidden
    SELECT alone withholds the entry, and one that adds hidden ASK may list it],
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
    and to the shortcut's graph. Credentials
    that each profile refuses, also through a quads shortcut, with a triple term, a
    directional literal or a value object of type `rdf:dirLangString`,
    with a value tagged `en_US`, beside `en-US` signed and kept as `en-us`, with a context URL inside
    the subject that is undeclared or whose copy has another digest, beside one naming a
    declared context with a matching copy within the limits, and under `eddsa-jcs-2022` with a proof
    context whose second URL differs from the document's. Views under `ecdsa-sd-2023` and
    `bbs-2023` showing the root type and issuer, with their quads, and those quads with the
    proof graph, failing. Credentials signed with a `created` that
    ends in `Z`, has a numeric offset or has no time zone, the last refused. For the
    #link("../zksparql-answers/#sec-profile-jose")[JOSE and COSE envelopes]: a header with an extra member, a
    repeated member, a payload with a `jti` member, a COSE header with label 15, and `exp`
    and `validUntil` that disagree (refused), and a `JsonWebKey` entry of a trust list,
    which gives no key for the profile. Under `ecdsa-sd-2023`, a derived proof whose
    proof-scoped key has 35 bytes, accepted, beside one with 36 bytes, refused], [group ISS],
  [Result forms], [Canonical results for the three query forms, with rows in canonical
    order, among them, in every input order, the rows of
    `SELECT ?rank ?x WHERE { VALUES (?rank ?x) { (2 "1.00000001"^^xsd:decimal) (0 "+1.00000002"^^xsd:decimal) (1 "1.0"^^xsd:float) } } ORDER BY ?x`
    in the order of the ranks 1, 2 and 0, one vector per literal group of the value order,
    `rdf:langString` included, and one for triple terms, the rows
    `<https://example.org/z>` and `<https://example.org/é>` in either order, `z` first,
    `SELECT ?x ?y ?x WHERE { ?x <urn:p> ?y }` over one triple with `vars` `["x","y"]`, a
    result graph with an
    `rdf:JSON` literal, and CONSTRUCT results with the language tags `en-US` and `en-us`
    and identical bytes. Near misses with the error type, among them a node object without
    triples and, on a direct call, a result graph with `@index` on a node object. Contained
    results for `SELECT DISTINCT ?s {?s ?p ?o} LIMIT 1`, accepted, and
    `ASK {?s ?p ?o} GROUP BY ?s HAVING (COUNT(*) = 1)`, refused. A view query with
    `FILTER(isIRI(?x))`, outside the monotone fragment, which a method over views refuses],
    [#link("../zksparql-answers/#req-vcq-alg-10")[VCQ-ALG-10], #link("../zksparql-answers/#req-vcq-pre-3")[VCQ-PRE-3], #link("../zksparql-answers/#req-vcq-ans-2")[VCQ-ANS-2]],
  [Status], [Entries with `statusSize` absent, `1` in JSON or `"1"^^xsd:integer`, accepted,
    and `"1"^^xsd:string` or two values, refused], [#link("../zksparql-answers/#req-vcq-chk-4")[VCQ-CHK-4]],
  [Validity], [Credential `validFrom` and `validUntil` ending in `Z` or with a numeric offset, accepted,
    and with no time zone or typed `xsd:string`, failing, each with a well-formed
    `created`. JOSE envelopes with a valid start, alike in every other respect, with `exp`
    equal to `validityTime`, failing with `CREDENTIAL_CHECK_FAILED_ERROR` at step 7 of Create
    Answer Presentation, and one second after it, passing],
    [#link("../zksparql-answers/#req-vcq-chk-7")[VCQ-CHK-7]],
  [String comparison], [Requests and results whose strings differ in Unicode normalization
    or in the case of a language tag], [#link("../zksparql-answers/#req-vcq-doc-11")[VCQ-DOC-11]],
  [Revealed records], [Record sequences that pass and that fail, per form of issuer policy,
    among them a record naming `DataIntegrityRdfc` by its term, passing, beside the same with
    its full IRI, failing with `REVEALED_SIGNATURE_ERROR`],
    [#link("../zksparql-answers/#req-vcq-pre-5")[VCQ-PRE-5], #link("../zksparql-answers/#req-vcq-pre-6")[VCQ-PRE-6]],
  [Verification order], [Presentations with two faults each, with the one error type that
    the order of steps yields, among them a CONSTRUCT answer without `resultGraph`, a result
    graph with `@index` on a node object beside the same graph without it, and a
    presentation whose `type` has one of its two values beside one with both, each with a
    wrong `requestDigest` and alone as the control for that pairing, and a presentation with a known term in
    another object], [#link("../zksparql-answers/#req-vcq-alg-11")[VCQ-ALG-11], #link("../zksparql-answers/#req-vcq-doc-13")[VCQ-DOC-13]],
  [Creation order], [Requests and holder inputs with two faults each, such as a result
    over `maxResultSize` and a differing agreed commitment, with the error type, and an
    empty CONSTRUCT result and a failing evaluation, each alone. Credential cases that the
    method assigns to step 8 and to step 12, the latter with a declining holder. A direct
    `Prove` for `ASK {?s ?p ?o}` over one credential: `true` proved, `false` failing with
    another error. For a method with procedure cases, a supplied result other than the
    procedure's, failing with `PROOF_CREATION_ERROR`, and a procedure that meets a listed
    case, refused with `RESULT_NOT_PROVABLE_ERROR`. Two issuances of one credential graph by one issuer under P-256 and
    P-384, refused by Build with `CREDENTIAL_NOT_ADMITTED_ERROR`. Zero and one credential
    under an entry whose request limits start at one, zero refused by Build with
    `BOUND_EXCEEDED_ERROR` before `decide`], [#link("../zksparql-answers/#req-vcq-alg-5")[VCQ-ALG-5], #link("../zksparql-answers/#req-vcq-alg-6")[VCQ-ALG-6], #link("../zksparql-answers/#req-vcq-ans-6")[VCQ-ANS-6], #link("../zksparql-answers/#req-vcq-dat-5")[VCQ-DAT-5]],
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

- Reuse modes: the request and presentation code does not process `reuseMode`\; only the
  vocabulary, the JSON-LD context and the shapes carry it.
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
- #link("../zksparql-answers/#sec-profile-jose")[JOSE and COSE envelopes]: `vc+jwt` with
  ES256 is implemented and tested\; `vc+cose`, EdDSA and ES384 are not implemented. The code
  does not refuse the claims `jti`, `sub`, `cnf`, `vc` and `vp`, and it maps `exp` to
  `cred:validUntil`, which may equal `validityTime`, where
  #link("../zksparql-answers/#req-vcq-chk-7")[VCQ-CHK-7] requires the `expires` instant to
  be after it.
