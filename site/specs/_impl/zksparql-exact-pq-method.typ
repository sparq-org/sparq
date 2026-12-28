== Post-Quantum Exact Proof Method for SPARQL Query Answers

=== Status of the implementation

The prototype consists of the module `pq` of `sparq-zk-exact`, the module `columns::registry`
of `sparq-merkle-suite` and the crate `sparq-whir`, at revision `b2dfb7b08` (pull request 7680,
not merged). It is research grade and has no external audit. It builds on revision
`61cd31141` of version 2 of the exact method (profile `algebra-bn254-v13`). `sparq-whir` builds on `provekit-whir` 0.3.0 and on parts of
ProveKit 1.2.1. The prototype keeps up to eight compiled shapes in a process-wide cache. A request
of a cached shape is answered faster, so its timing can show that the holder handled the shape
before. `pq::forget_keys` empties the cache, which is the only one that holds these shapes. A
request that is still compiling when it runs keeps its shape afterwards.

=== Differences between code and specification

- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
- For MIN, MAX and a Slice with LIMIT 1 and no OFFSET the prototype compares each row with a
  running extreme. With more than one credential slot and more than 25 rows it also bounds the
  compared values. #link("../zksparql-exact-method/#req-exact-34")[EXACT-34] compares each row
  with the selected row.
- The prototype reports one refusal for all failures of the holder, including the key digest and
  admission. The specification maps them to the errors of
  #link("../zksparql-exact-pq-method/#req-pqx-29")[PQX-29].

=== Test vectors

Appendix A of the specification lists component values. The crate computed them, and a separate
program recomputed the credential tree, the message, the registry, the state digest, the
authorization tuple, the commitment, the context, the binding word, the public inputs, the
compiled system, the length budget, the key digest, the protocol
identifier and the sumcheck transcript of one proof from the text of the specification. The WHIR
protocol, the serialization of its configuration and the constraint matrices came from the
referenced sources. JSON files remain to be published.
