// Implementation material of the exact method (zksparql-exact-method.typ). Plain Typst body
// text, included by zksparql-implementation-report.typ.

== Exact Proof Method for SPARQL Query Answers

=== Status of the exact prototype <impl-exact-status>

The prototype consists of the crates `sparq-zk-exact` and `sparq-merkle-suite` at revision
`72746aa43`. It supports `schnorr-poseidon2-columns-v3` in hidden mode with listed keys or a
pinned list.

- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
