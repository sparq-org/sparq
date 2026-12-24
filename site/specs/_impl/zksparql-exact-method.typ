// Implementation material of the exact method (zksparql-exact-method.typ). Plain Typst body
// text, included by zksparql-implementation-report.typ.

== Exact Proof Method for SPARQL Query Answers

=== Status of the exact prototype <impl-exact-status>

The prototype consists of the crates `sparq-zk-exact` and `sparq-merkle-suite` at revision
`e1bba45cd`. It supports `schnorr-poseidon2-columns-v3` in hidden mode with listed keys or a
pinned list.

- The prototype accepts queries without `VERSION` and with `VERSION "1.1"`. The specification
  permits `VERSION "1.2"` (#link("../zksparql-answers/#req-vcq-req-4")[VCQ-REQ-4]).
- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
