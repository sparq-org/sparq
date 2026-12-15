== zkRDF Proof Method for SPARQL Query Answers

=== From Appendix A (Test vectors), Issue 7: the planned set of test vectors

For each configuration the planned set covers every operation and includes the following material.

- Fixed issuer keys, random draws and labels, signed lists, messages, base forms and view forms.
- A JSON-LD request, entry, canonical request N-Quads and request digest. Include cases for both spellings of the SHA-256 choice.
- An accepted exchange with every intermediate value, including the selection, key table, input dataset in N-Quads, intervals, canonical result, statement, commitment, binding digest, transcripts, challenge, responses, method proof bytes, presentation and expected service result.
- Failing inputs for each fallible step of `Derive`, `Order`, `Prove`, `Verify`, Parse, `Supports` and `EstablishKey`, each limit in Table 8 and each condition of well-formedness. Include witnesses for R1 and R2 and the expected refusal, a method proof that differs from an accepted one only in the Boolean of `result`, and a count of hidden responses that fails only for the last view. For inputs that reach `Prove` and for inputs of Create, record the first error and whether `decide` is called.
- For Create, one credential with its root rows on a separate root and the claims `ex:s ex:p 7` and `ex:s ex:q 8`, an ASK with the 17 patterns `ex:s ?p1 ?o1` to `ex:s ?p17 ?o17`, each with fresh variables, followed by `ex:s ex:p ?v` and `FILTER (?v > 3)`, and a plan that fills both claims and the root rows, shows `ex:s`, hides `7` and has no range key. The expected first error is `BOUND_EXCEEDED_ERROR` of Build Input Dataset. With one initial pattern in the place of the 17 it is `RESULT_NOT_PROVABLE_ERROR` of step 8. In neither case is `decide` called.
- A direct call of `Prove` with a witness whose labels are shorter than 32 digits, which `Prove` keeps (#link("../zksparql-zkrdf-method/#req-zkrdf-13")[ZKRDF-13]), and one with the two labels for one term of Issue 8, for which `Prove` draws two masks.
- A view at the key position of a key that the request lists for issuer B alone, whose credential is signed under that key and names issuer A: a direct call of `Prove` fails with `PROOF_CREATION_ERROR` in step 3, and Create fails with `CREDENTIAL_NOT_ADMITTED_ERROR` of Build Input Dataset. With a credential that names issuer B, a direct call of `Prove` returns a method proof.
- A direct call of `Prove` for `ASK { ?s <urn:missing> ?o }` with the claimed result `true` over one admitted view that has no predicate `urn:missing`: `PROOF_CREATION_ERROR` in step 3. As control, a true ASK whose view hides a matching object constant: `RESULT_NOT_PROVABLE_ERROR` in step 4 (R2). As R1 controls, `FILTER (?v > 3)` on the sole object `"4.2"^^xsd:decimal`: refusal in step 4; on `"2.2"^^xsd:decimal`: failure in step 3.
- A direct call of `Prove` for the mixed view of Issue 8 with the last pattern `ex:s ex:q 7`: one solution per prefix over the masked graph, beyond row 4 of Table 8 at the 17th prefix over the views, a true ASK over the views, and refusal in step 4 (R2).
- The integers $-2^63 - 1$ and $2^63$ as a filter constant (`Supports` fails), in a graph for issuance (Issue Credential fails) and in a base form (the base-form steps fail), with $-2^63$ and $2^63 - 1$ as accepted controls.
- A signed list with the IRIs `<https://example.org/é>` and `<https://example.org/z>`, in the order of their lines, with base forms shown as JSON source. The base-form steps accept `<https://example.org/é>` and `<https://example.org/\u00E9>` inside `triples` for the same line, since JSON parsing decodes the escape (#link("https://www.rfc-editor.org/rfc/rfc8259#section-7")[RFC 8259, Section 7]), and reject `<https://example.org/\\u00E9>`, which leaves an N-Triples escape in the decoded string.
- The two orders of the range keys of the two-label example of Issue 8, both accepted, whose method proofs begin `ranges` with different keys.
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
  [`proof-methods/answers`], [The adapter that offers the crate under the method IRI, with
    a local RDF form of the request that names a suite for each key and a key table from
    the keys that its request marks for this method.],
)

Table 14 of the zkRDF document (long form): the two entry points of the prototype.
