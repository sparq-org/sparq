== zkRDF Proof Method for SPARQL Query Answers

=== From Appendix A (Test vectors): the planned set of test vectors

For each configuration the planned vectors cover every operation. The fixtures
include fixed issuer keys, random draws, labels, signed lists, messages, base
forms and view forms. Each accepted exchange records the intermediate values
from the JSON-LD request and entry through the presentation and service result.
Request cases include canonical N-Quads, the request digest and both spellings
of the SHA-256 choice.

The plan covers every fallible step of `Derive`, `Order`, `Prove`, `Verify`, Parse,
`Supports` and `EstablishKey`, every Table 8 limit and each well-formedness
condition. For Create and `Prove` the vectors record the first error and whether
the holder service calls `decide`.

- *Signature mode.* Expect `hidden` in the entry, presentation and binding digest declaration. Reject `revealed` at `ResultKind` and a nonempty `revealedRecords` at `Verify`.
- *Identifiers.* Expect `Supports` to accept valid mixed profiles and listed keys.
  For invalid identifiers under #link("../zksparql-zkrdf-method/#req-zkrdf-36")[ZKRDF-36],
  expect `Supports` and `Verify` to fail and direct `Prove` to fail at step 1
  with `PROOF_CREATION_ERROR`.
- *Credential verification.* #link("../zksparql-zkrdf-method/#req-zkrdf-35")[ZKRDF-35]
  covers the returned maps for accepted base and view forms. Media type, JSON
  and payload conversion failures return `verified` false, an empty map,
  `application/json` and `CREDENTIAL_NOT_ADMITTED_ERROR`.
- *Selection and limits.* The ASK size examples use `FILTER (?v > 3)` and
  #link("../zksparql-zkrdf-method/#req-zkrdf-20")[selections] that pass `Derive` and `Order`.
  On the masked graph, 17 independent initial triple patterns with two matches
  each give $2^17$ prefix solutions before filtering. This exceeds the Table 8
  bound, so Build Input Dataset raises `BOUND_EXCEEDED_ERROR`. The single-pattern
  control reaches Create step 8 with a true ASK and no
  #link("../zksparql-zkrdf-method/#sec-zkrdf-intervals")[counted solution].
  Expect `RESULT_NOT_PROVABLE_ERROR` at that step.
  In #link("../zksparql-zkrdf-method/#sec-zkrdf-choices")[Example 2 of The holder’s choices],
  Choose Selection gives `RESULT_NOT_PROVABLE_ERROR` at Create step 6.
  The alternative selection under #link("../zksparql-zkrdf-method/#req-zkrdf-20")[ZKRDF-20]
  exceeds the prefix bound in Build. None of these cases reaches `decide`.
- *Masking and order.* Expect direct `Prove` to retain valid placeholder labels
  of 1–32 digits and Create to use 32 digits for new selections
  (#link("../zksparql-zkrdf-method/#req-zkrdf-13")[ZKRDF-13]).
  The vectors cover masking across views, range key order and the
  #link("../zksparql-zkrdf-method/#sec-zkrdf-dataset")[ordering rule].
  Under #link("../zksparql-zkrdf-method/#req-zkrdf-34")[ZKRDF-34], inconsistent
  masking gives `CREDENTIAL_NOT_ADMITTED_ERROR` in `Order` and failure at step 3
  of direct `Prove`.
- *Authorization and result integrity.* Expect a method proof in the authorized
  ASK control. Issuer authorization failures give `CREDENTIAL_NOT_ADMITTED_ERROR`
  in Build and `PROOF_CREATION_ERROR` at direct `Prove` step 3. That step also
  rejects a claimed match when ASK is false. After steps 1–3 pass for a true ASK,
  expect direct `Prove` to refuse at step 4 with `RESULT_NOT_PROVABLE_ERROR` exactly when every
  solution falls under #link("../zksparql-zkrdf-method/#sec-zkrdf-intervals")[R1 or R2].
  Verification cases cover result integrity, masked views and response counts.
- *Term encodings.* The integer tests cover constants in equality filters,
  issuance and base forms. Expect acceptance at $-2^63$ and $2^63 - 1$ and
  refusal just outside those limits. The base-form
  cases cover Unicode order and acceptance of equivalent JSON spellings
  (#link("https://www.rfc-editor.org/rfc/rfc8259#section-7")[RFC 8259, Section 7]).
  Expect rejection of noncanonical N-Triples.
- *Commitment and evaluation.* For a fixed hash, identical ordered masked
  views including labels give equal commitments. Code N of Table 13 covers recomputation from those views alone.
  Differential tests compare matches and answers with SPARQL 1.2 evaluation
  using the main specification’s date comparisons.

=== From Appendix A (Test vectors): the tests of the prototype

The prototype tests at `93c687c` draw keys and scalars at run time. The fixed-input test `draft_sha256_known_answers` exercises the standard BBS byte interface. The profile-specific interface identifier and RDF messages remain to be covered by fixed inputs.

=== From Appendix B (Implementation status)

This non-normative section covers two local entry points at `4b18f3d58`.
In v1, SHA-256 of the JSON pair of declaration and request gives the request digest
supplied to the composite challenge. The declaration includes `"result_kind":"contained"`.
The request contains ordered issuer records. The #link("../zksparql-zkrdf-method/#sec-zkrdf-statement")[v2 binding digest]
hashes the declaration in Binding Digest step 1 and a binding object containing ordered
hexadecimal public keys.
See #link(<impl-answers-method-specs>)[Appendix F] for shared request processing.

#table(
  columns: (1.3fr, 3.6fr),
  table.header[Entry point][Capabilities],
  [`crates/sparq-zkrdf`], [`issue`, `prove` and `verify` use ground graphs, with range proofs
    for comparable `xsd:integer` and `xsd:date` values. The request carries a query, domain,
    32-byte challenge, two bounds and `trusted_issuers`. Each record holds an issuer,
    verification method and BBS public key. Records have distinct keys and follow
    verification method IRI order. The crate admits only positive ASK answered `true` (contained).],
  [`proof-methods/answers`], [The adapter selects the request’s zkRDF keys, orders the records,
    uses the audience as domain and passes the outer request digest as the inner challenge.],
)

Table 14. Prototype entry points on 16 December 2026 (long form).

The prototype implements `urn:sparq:vcq:method:zkrdf:v1` and the profile
`urn:sparq:vcq:zkrdf:ground-statements:v1`. The #link("../zksparql-zkrdf-method/#sec-zkrdf-entry")[v2 method entry] and profile remain pending.

- Issuance keeps credentials in memory. The serialized base and view forms of
  #link("../zksparql-zkrdf-method/#req-zkrdf-17")[ZKRDF-17] and admission under #link("../zksparql-zkrdf-method/#req-zkrdf-15")[ZKRDF-15] remain pending.
- Evidence for suite admission under #link("../zksparql-zkrdf-method/#sec-zkrdf-config")[Configurations]
  remains open under SA1.
- The vector index `index.json` at
  `https://w3id.org/sparq/vcq/vectors/` lists this method's set "Per configuration, every
  operation" with the status "not yet published".
