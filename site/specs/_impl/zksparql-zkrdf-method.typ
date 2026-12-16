== zkRDF Proof Method for SPARQL Query Answers

=== From Appendix A (Test vectors): the planned set of test vectors

For each configuration the planned set covers every operation and includes the following material.

- Fixed issuer keys, random draws and labels, signed lists, messages, base forms and view forms.
- A JSON-LD request, entry, canonical request N-Quads and request digest. Include cases for both spellings of the SHA-256 choice.
- Two requests that differ only in the `id` of one listed Multikey, `sec:k` in one and `https://w3id.org/security#k` in the other, with equal canonical N-Quads and request digests: `Supports` fails for the first and returns ok for the second (#link("../zksparql-zkrdf-method/#req-zkrdf-36")[ZKRDF-36]), and `Verify` fails for a statement of the first. Direct proving: a request that adds to an accepted one a second listed-keys requirement whose unused Multikey has the `id` `sec:k` and only the profile `DataIntegrityRdfc`, with `"cryptosuite":["eddsa-rdfc-2022"]` and the updated request digest and resolved policy, for which a direct call of `Prove` fails in step 1 with `PROOF_CREATION_ERROR`\; as control, the same request with `https://w3id.org/security#k`, for which `Prove` returns a method proof.
- A trust requirement whose `securingMechanism` lists the zkRDF profile IRI `urn:sparq:vcq:zkrdf:ground-statements:v2` and the term `DataIntegrityRdfc`, with the Multikey `id` `https://w3id.org/security#k` and the request member `"cryptosuite":["eddsa-rdfc-2022"]`, beside the pair above: the request passes Validate Query Request, the element's profiles are the zkRDF profile and the IRI of `DataIntegrityRdfc`, and `Supports` returns ok.
- An accepted exchange with every intermediate value, including the selection, key table, input dataset in N-Quads, intervals, canonical result, statement, commitment, binding digest, transcripts, challenge, responses, method proof bytes, presentation and expected service result.
- Failing inputs for each fallible step of `Derive`, `Order`, `Prove`, `Verify`, Parse, `Supports` and `EstablishKey`, each limit in Table 8 and each condition of well-formedness. Include witnesses for R1 and R2 and the expected refusal, a method proof that differs from an accepted one only in the Boolean of `result`, and a count of hidden responses that fails only for the last view. For inputs that reach `Prove` and for inputs of Create, record the first error and whether `decide` is called.
- Verify Credential (#link("../zksparql-zkrdf-method/#req-zkrdf-35")[ZKRDF-35]): an accepted base form and view form with their returned maps\; a media type other than `application/json`\; a base form with a duplicate JSON member\; and a signed, correctly ordered list with a `cred:issuer` triple and no `rdf:type cred:VerifiableCredential` triple, which passes the base-form steps and fails Convert Payload. Each failure returns `verified` false, the empty map, `application/json` and `CREDENTIAL_NOT_ADMITTED_ERROR`.
- For Create, one credential with its root rows on a separate root and the claims `ex:s ex:p 7` and `ex:s ex:q 8`, an ASK with the 17 patterns `ex:s ?p1 ?o1` to `ex:s ?p17 ?o17`, each with fresh variables, followed by `ex:s ex:p ?v` and `FILTER (?v > 3)`, and a plan that fills both claims and the root rows, shows `ex:s`, hides `7` and has no range key. The expected first error is `BOUND_EXCEEDED_ERROR` of Build Input Dataset. With one initial pattern in the place of the 17 it is `RESULT_NOT_PROVABLE_ERROR` of step 8. In neither case is `decide` called.
- For Create, the credential and query of #link("../zksparql-zkrdf-method/#sec-zkrdf-choices")[The holder's choices], with the claims `ex:s ex:p 7` and `ex:s ex:q 7`: with Choose Selection, `RESULT_NOT_PROVABLE_ERROR` in step 6\; with the selection under #link("../zksparql-zkrdf-method/#req-zkrdf-20")[ZKRDF-20] that shows `ex:s` and fills both claims and the root rows, `BOUND_EXCEEDED_ERROR` of Build Input Dataset. In neither case is `decide` called.
- A direct call of `Prove` with a witness whose labels are shorter than 32 digits, which `Prove` keeps and which Create, writing 32 digits, does not produce (#link("../zksparql-zkrdf-method/#req-zkrdf-13")[ZKRDF-13]), and one with two labels for one term, for which `Prove` fails in step 3 with `PROOF_CREATION_ERROR` (#link("../zksparql-zkrdf-method/#req-zkrdf-34")[ZKRDF-34]).
- A view at the key position of a key that the request lists for issuer B alone, whose credential is signed under that key and names issuer A: a direct call of `Prove` fails with `PROOF_CREATION_ERROR` in step 3, and Create fails with `CREDENTIAL_NOT_ADMITTED_ERROR` of Build Input Dataset. With a credential that names issuer B, a direct call of `Prove` returns a method proof.
- A direct call of `Prove` for `ASK { ?s <urn:missing> ?o }` with the claimed result `true` over one admitted view that has no predicate `urn:missing`: `PROOF_CREATION_ERROR` in step 3. As control, a true ASK whose view hides a matching object constant: `RESULT_NOT_PROVABLE_ERROR` in step 4 (R2). As R1 controls, `FILTER (?v > 3)` on the sole object `"4.2"^^xsd:decimal`: refusal in step 4; on `"2.2"^^xsd:decimal`: failure in step 3.
- A direct call of `Prove` for a mixed view, in which one term is both shown and hidden, with the last pattern `ex:s ex:q 7`: `Prove` fails in step 3 (#link("../zksparql-zkrdf-method/#req-zkrdf-34")[ZKRDF-34]).
- One credential with its root rows on a separate root and the consecutive claims `<urn:s> <urn:p> 7`, `<urn:s> <urn:q> 7` and `<urn:s> <urn:r> 7`, all filled, with only the subject of the middle claim hidden, and `ASK { ?s <urn:q> 7 }`. Prover side: `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR` and a direct call of `Prove` fails in step 3 (#link("../zksparql-zkrdf-method/#req-zkrdf-34")[ZKRDF-34]). Verifier side: a method proof computed for this masking without those tests passes `Verify`, and the witness of soundness step 6 takes $C$ in received order (#link("../zksparql-zkrdf-method/#sec-zkrdf-dataset")[ordering rule of `Order`]).
- The integers $-2^63 - 1$ and $2^63$ as a filter constant (`Supports` fails), in a graph for issuance (Issue Credential fails) and in a base form (the base-form steps fail), with $-2^63$ and $2^63 - 1$ as accepted controls.
- A signed list with the IRIs `<https://example.org/é>` and `<https://example.org/z>`, in the order of their lines, with base forms shown as JSON source. The base-form steps accept `<https://example.org/é>` and `<https://example.org/\u00E9>` inside `triples` for the same line, since JSON parsing decodes the escape (#link("https://www.rfc-editor.org/rfc/rfc8259#section-7")[RFC 8259, Section 7]), and reject `<https://example.org/\\u00E9>`, which leaves an N-Triples escape in the decoded string.
- Both orders of the range keys of a credential whose term carries two labels: `Order` raises `CREDENTIAL_NOT_ADMITTED_ERROR` and a direct call of `Prove` fails in step 3 (#link("../zksparql-zkrdf-method/#req-zkrdf-34")[ZKRDF-34]).
- Two witnesses whose credentials differ in a hidden term and whose masked views, labels included, are equal, with equal dataset commitments and the recomputation of $k$ from the received masked views alone (code N of Table 13).
- A differential test comparing matches and answers to SPARQL 1.2 evaluation with the main specification's date comparisons.

=== From Appendix A (Test vectors): the tests of the prototype

The prototype tests at `93c687c` draw keys and scalars at run time. The fixed-input test `draft_sha256_known_answers` exercises the standard BBS byte interface. The profile-specific interface identifier and RDF messages remain to be covered by fixed inputs.

=== From Appendix B (Implementation status)

This section is non-normative. It describes the sparq repository at commit `93c687c` on
13 December 2026, together with the work that the subsection #link(<impl-answers-method-specs>)[From Appendix F, Proof method specifications] of the main specification's part of this report names for all
sparq implementations. The prototype has two entry points, and both
use local forms of the request and the presentation. The crate computes the messages, the
signature parameters, the proofs, the proof challenge and the dataset commitment as the zkRDF method
specifies, and the adapter offers the entry of #link("../zksparql-zkrdf-method/#sec-zkrdf-entry")[Proof method entry]. The code implements
only the SHA-256 value of the in-proof hash.

#table(
  columns: (1.3fr, 3.6fr),
  table.header[Entry point][Capabilities],
  [`crates/sparq-zkrdf`], [`issue`, `prove` and `verify`, with its own request of a query,
    a list of keys, a domain, a 32-byte challenge and two bounds. Issues over ground graphs
    whose `xsd:integer` and `xsd:date` literals are comparable, keeps the base form in
    memory, and proves ranges for compared variables.],
  [`proof-methods/answers`], [The adapter that offers the crate under the method IRI
    `urn:sparq:vcq:method:zkrdf:v1`, with
    a local RDF form of the request that names a suite for each key and a key table from
    the keys that its request marks for this method.],
)

Table 14 of the zkRDF document (long form): the two entry points of the prototype.

At sparq revision `941bc2de2`:

- The prototype implements a predecessor under `urn:sparq:vcq:method:zkrdf:v1` and the
  profile IRI `urn:sparq:vcq:zkrdf:ground-statements:v1`\; `zkrdf:v2` and
  `ground-statements:v2` are not implemented. Its issuance keeps a credential as an
  in-memory value, without the serialized base form and view form of
  #link("../zksparql-zkrdf-method/#req-zkrdf-17")[ZKRDF-17], and does not apply the admission of #link("../zksparql-zkrdf-method/#req-zkrdf-15")[ZKRDF-15].
- The check of item 3 of suite admission (#link("../zksparql-zkrdf-method/#sec-zkrdf-config")[Configurations], stated
  in SA1) for the points of Table 3 has not been performed.
- No vector of the planned set above has a file. The vector index `index.json` at
  `https://w3id.org/sparq/vcq/vectors/` lists this method's set "Per configuration, every
  operation" with the status "not yet published".
