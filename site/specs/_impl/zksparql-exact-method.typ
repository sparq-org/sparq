// Implementation material of the exact method (zksparql-exact-method.typ). Plain Typst body
// text, included by zksparql-implementation-report.typ.

== Exact Proof Method for SPARQL Query Answers

=== Status of the exact prototype <impl-exact-status>

The prototype consists of the crates `sparq-zk-exact` and `sparq-merkle-suite` at revision
`72746aa43`. It supports `schnorr-poseidon2-columns-v3` in hidden mode with listed keys or a
pinned list.

- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
- A comparison of an `xsd:dateTime` without a timezone with one that has a timezone raises an
  error if they are up to 14 hours apart.
  #link("../zksparql-exact-method/#req-exact-39")[EXACT-39] excludes these comparisons, and
  #link("../zksparql-answers/#sec-answers")[Definition 2] reads a missing timezone as `Z`.
