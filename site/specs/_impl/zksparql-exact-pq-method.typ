== Post-Quantum Exact Proof Method for SPARQL Query Answers

=== Status of the implementation

The prototype consists of the module `pq` of `sparq-zk-exact`, the module `columns::registry`
of `sparq-merkle-suite` and the crate `sparq-whir`, at revision `1affdd309`. The crate
`sparq-zk-exact-wasm` binds holder and verifier to JavaScript.
It is research grade and has no external audit. It builds on version 2 of the exact method (profile `algebra-bn254-v16`). `sparq-whir` builds on `provekit-whir` 0.3.0 and on parts of
ProveKit 1.2.1. The prototype keeps up to eight compiled shapes and the sizes of up to eight more in process-wide caches. A request
of a cached shape is answered faster, so its timing can show that the holder handled the shape
before. `pq::forget_keys` empties these caches, the only ones that hold such shapes. A
request that is still compiling when it runs keeps its shape afterwards.

=== Differences between code and specification

- The prototype names the securing mechanism `urn:sparq:vcq:issuance:columns:v1`. The
  specification uses the term `Columns`.
- The prototype reports one refusal for all failures of the holder, including the key digest and
  admission, with three exceptions. It names the data conditions that a request lacks. An answer of
  more than J rows and data outside the conditions have their own errors, which stay with the
  holder. The specification maps the failures to the errors of
  #link("../zksparql-exact-pq-method/#req-pqx-29")[PQX-29].

=== Test vectors

Appendix A of the specification lists component values. The crate computed them, and a separate
program recomputed the credential tree, the message, the registry, the state digest, the
authorization tuple, the commitment, the context, the binding word, the public inputs, the
compiled system, the length budget, the key digest, the protocol
identifier, the signed status and pseudonym values and the sumcheck transcript of one proof from the text of the specification. The WHIR
protocol, the serialization of its configuration and the constraint matrices came from the
referenced sources. JSON files remain to be published.
