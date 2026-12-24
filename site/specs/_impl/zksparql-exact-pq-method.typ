== Post-Quantum Exact Proof Method for SPARQL Query Answers

=== Status of the implementation

The prototype consists of the module `pq` of `sparq-zk-exact`, the module `columns::registry`
of `sparq-merkle-suite` and the crate `sparq-whir`, at revision `abce6d4ff`. It is research
grade and has no external audit. `sparq-whir` builds on `provekit-whir` 0.3.0 and on parts of
ProveKit 1.2.1.

=== Differences between code and specification

- The prototype writes the four registry members beside `verificationMethod` in the `IssuerKeys`
  requirement. The specification places them in the key object
  (#link("../zksparql-exact-pq-method/#req-pqx-12")[PQX-12]).
- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
- The prototype reports one refusal for all failures of the holder. The specification maps them
  to the errors of #link("../zksparql-exact-pq-method/#req-pqx-29")[PQX-29].

=== Test vectors

Appendix A of the specification lists component values. The crate computed them, and a separate
program recomputed the registry, the state digest, the authorization tuple, the commitment, the
context, the public input, the compiled system, the key digest, the length budget and the sumcheck
transcript of one proof from the text of the specification. The WHIR protocol and the constraint
matrices came from the referenced sources. JSON files remain to be published.
