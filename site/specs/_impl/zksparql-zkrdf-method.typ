== zkRDF Proof Method for SPARQL Query Answers

=== From Appendix B (Implementation status)

The table lists the local entry points at sparq main revision `73fa7e891` for ASK v1, ASK v3 and ordered matches (Table 2 of the
#link("../zksparql-zkrdf-method/#sec-zkrdf-config")[specification]). Typed matches is under development.

#table(
  columns: (1.3fr, 3.6fr),
  table.header[Entry point][Capabilities],
  [`crates/sparq-zkrdf`], [`Profile::Ask`, `Profile::AskV3` and `Profile::Matches`
    correspond to ASK v1, ASK v3 and ordered matches. `Profile::issue` signs a ground graph in the
    statement order of the profile. `prove` and `verify` take a native request with the query, ordered issuer records,
    domain, 32-byte challenge and both bounds. `Presentation::decode` and `encode` implement the JSON
    encoding of the #link("../zksparql-zkrdf-method/#sec-zkrdf-proof")[method proof].],
  [`proof-methods/answers`], [The adapter selects the request's keys for the method, sorts the records by verification
    method IRI, uses the audience as domain and passes the outer request digest as the inner challenge.],
)

- The crate keeps issued credentials in memory. The serialized base and view forms of
  #link("../zksparql-zkrdf-method/#req-zkrdf-17")[ZKRDF-17] are planned.
- The adapter exchanges the types `Request` and `AnswerPresentation` of `proof-methods/answers` as JSON.
  See #link(<impl-answers-method-specs>)[Appendix F] for shared request processing.
- `urn:sparq:vcq:method:zkrdf:v2` has no implementation.

=== From Appendix A (Test vectors): the tests in the repository

#table(
  columns: (1.6fr, 3.3fr),
  table.header[Location][Subject],
  [`crates/sparq-zkrdf/src/tests.rs`], [Views, signature and range proofs, statement order, evaluation, multiplicity and limits],
  [`crates/sparq-zkrdf/tests/method.rs`], [Exchanges through the public interface],
  [`crates/sparq-zkrdf/tests/*.json`], [Archived method proofs, used as regression fixtures],
  [`proof-methods/answers/tests`], [Requests, presentations and refusals through the adapter],
)

=== From Appendix A (Test vectors): the planned set of test vectors

Planned vectors cover every operation for each method, with fixed issuer keys, random draws, labels, signed lists, messages
and intermediate values.

- *Statement order.* One graph under both orders, with the derived HMAC key and each sort key
  (#link("../zksparql-zkrdf-method/#req-zkrdf-38")[ZKRDF-38]).
- *Term encodings.* The bounds of `xsd:integer`, `xsd:unsignedInt` and `xsd:date`, all time zone spellings of one instant, noncanonical literals
  and base directions under each method.
- *Queries.* Each row of Tables 8 and 10 with an accepted and a refused query, and the numbering of nested scopes.
- *Intervals.* Each comparison operator at the ends of its kind and at a timestamp block.
- *Evaluation.* Visible and hidden operands, `OPTIONAL`, `UNION`, `VALUES`, `GROUP BY`, `LIMIT` with equal ranks at each criterion of the tie
  order, evaluation sizes at and above 100,000 (#link("../zksparql-zkrdf-method/#req-zkrdf-43")[ZKRDF-43]), and template blank nodes in
  nested property lists and collections. Differential tests compare results with a SPARQL 1.2 engine.
- *Multiplicity.* Resolved parts, parts that need pair comparisons, and totals at and above N(N−1)/2
  (#link("../zksparql-zkrdf-method/#req-zkrdf-40")[ZKRDF-40]).
- *Encoding.* Member order, white space, repeated and unknown members, padded digests and the length limit
  (#link("../zksparql-zkrdf-method/#req-zkrdf-12")[ZKRDF-12]).
- *Errors.* The first error of every step of `Derive`, `Order`, `Prove`, `Verify`, Parse, `Supports` and `EstablishKey`.

The implementation's own limits under #link("../zksparql-zkrdf-method/#req-zkrdf-43")[ZKRDF-43], each reported as `RESOURCE_LIMIT_ERROR`: 100,000 working rows, 2^28 bytes of working rows, and, on the joined branch of the compact method, 128 levels of algebra, where each BIND, VALUES, OPTIONAL, FILTER and operator of a flat list adds one level.

The vector index `index.json` at `https://w3id.org/sparq/vcq/vectors/` lists this set as "Per configuration, every
operation" with the status "not yet published".
