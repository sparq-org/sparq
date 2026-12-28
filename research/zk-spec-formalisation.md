# Formal specification of the query-answer specification and its proof-method specifications

Status: design record, 13 December 2026. Scope: `site/specs/zksparql-answers.typ` (the main
specification), the proof-method specifications that accompany it, and
`site/specs/zk-merkle-cryptosuite.typ`.

## Question

The maintainer asked whether the main specification and the proof-method specifications can be
written in a formalised or formally specified form, and to adopt that where it is practical. This
record surveys how standards bodies formalise specifications today, maps each technique to a part
of these documents, and records what we adopt, in what order, and what we leave out.

## What a specification can formalise

A specification of this kind has five kinds of content, and each has a different best tool:

| Content | Example in these documents | Formalisation |
|---|---|---|
| Data model (shape of a resource) | the query request and the answer presentation | vocabulary + JSON-LD context (already normative), SHACL shapes |
| Definitions (what a value means) | input dataset, answer, the statement a proof binds | mathematical definitions; a mechanised model in a proof assistant |
| Algorithms (what an implementation does) | request digest, build the input dataset, verify a presentation | numbered-step algorithms with typed inputs, outputs and named errors; an executable model |
| Protocol properties (what holds across messages) | a presentation answers only the request it was made for; no replay across verifiers | a symbolic protocol model (Tamarin, ProVerif) |
| Cryptographic encodings | Merkle leaves, comparison keys, signed message | an executable specification in a typed language, checked against test vectors |

## Prior art

- **W3C VC Data Integrity and its cryptosuites** (`vc-data-integrity`, `vc-di-eddsa`,
  `vc-di-ecdsa`, `vc-di-bbs`) write every operation as a numbered algorithm with named inputs and
  outputs and errors that carry named error types (`PROOF_VERIFICATION_ERROR` and others), and
  ship test vectors. This is the bar a W3C reviewer will hold these documents to, and it is
  informal but precise.
- **W3C QA Framework: Specification Guidelines** asks for a conformance clause, named classes of
  products and test assertions that can be identified. Stable requirement identifiers indexed by
  class of product meet that, as `trust-expression.typ` already does.
- **WebAssembly SpecTec** (adopted by the WebAssembly CG in March 2025; PLDI 2024): one DSL source
  generates the formal rules, the prose pseudocode, an interpreter that passes the official test
  suite, and Coq/Rocq definitions. It is the strongest current example of a standard whose prose
  and formal semantics cannot diverge. P4 is adopting the same framework.
- **ESMeta** extracts a mechanised model from the ECMA-262 prose algorithms and uses it to find
  specification type errors and to generate conformance tests; it shows the value of writing
  algorithms in a regular enough style that a tool can read them.
- **Cedar** (AWS): each component has an executable Lean model with proofs of its key properties;
  the Rust implementation is checked against the Lean model by differential random testing, and
  a release waits until model, proofs and differential tests are current. This is the pattern
  closest to sparq, which already has a Lean development and Rust implementations.
- **hacspec / hax**: an executable, typed specification language for cryptographic primitives
  that translates to F*, Rocq and EasyCrypt and is tested against standard test vectors.
- **OpenID4VP** has had formal security analyses: in the Web Infrastructure Model (University of
  Stuttgart, 2023, and a 2025 analysis of OpenID4VP over the Digital Credentials API) and a
  Tamarin model of the BLE transport, which found a channel-binding gap. Analyses of this kind
  are what a reviewer will expect for the claim that a presentation is bound to one request.

## What sparq already has

- `formal/zk-sparql-lean/` (Lean 4.24, standard library only): Pérez–Arenas–Gutierrez bag
  semantics for a SPARQL fragment, proofs that each operator check relation of the circuit method
  holds exactly when its output is the algebra result, and that plans compose.
- `formal/sparql-crdt-lean/` (Lean 4.24, standard library only): convergence, add-wins and
  observed-remove for a model of the SPARQL-CRDT join, and refinement to its finite clock and
  cloud form. The model awaits independent review.
- `research/mechanized-proof-program.md`: the assurance vocabulary (proved, proved within bounds,
  exhaustively tested, differentially tested, conformance-pinned), Kani harnesses for functional
  properties.
- Normative vocabulary and JSON-LD context for the data model (`site/public/ns/vcq/`).

## Decision

Adopt five devices, in this order. Each is cheap relative to its value and each is a device a W3C
or IETF reviewer already recognises.

1. **Requirement identifiers and a requirement index** (main specification and every method
   specification). Every BCP 14 statement carries a stable identifier (`VCQ-<group>-<n>` in the
   main specification, `<method>-<n>` in a method specification), indexed by class of product in an
   appendix. Test vectors and tests cite the identifiers. Cost: editorial.
2. **Algorithms in Data Integrity form** with typed inputs and outputs and named error types, for
   every operation an implementer performs (request digest, input-dataset construction, create
   and verify an answer presentation; per method: prove, verify, every encoding). Written
   regularly enough that a later tool could extract them. Cost: editorial.
3. **Mathematical definitions** of the input dataset, the answer, and the statement a proof binds,
   with the symbols the paper uses, in the main specification. Cost: editorial.
4. **Machine-checkable data model**: SHACL shapes for the query request and the answer
   presentation, informative in version 1 (the prose requirements are normative, and a shape
   that disagrees with them is a bug in the shape), with the property tables generated from
   them; the JSON-LD context's SHA-256 digest printed in the specification once the context is
   complete. Positive and negative test vectors per requirement.
   Cost: one shapes file, one generator, the vectors; checked in CI with sparq's own SHACL engine.
5. **Mechanised model of the verifier** (Cedar pattern). A Lean 4 module beside the existing
   SPARQL development that models the verification algorithm of the main specification: the
   statement, the checks a verifier performs outside the proof, and the method interface
   (Prove/Verify as abstract functions with their declared assumptions). Theorems: acceptance
   implies the statement under the method's soundness assumption; a presentation accepted for one
   request digest, domain and challenge is rejected for any other; the challenge is consumed only
   on acceptance. The Rust verifiers are differentially tested against the Lean model's executable
   checks on generated presentations. Cost: one Lean module and one differential harness.

A **symbolic protocol model** (Tamarin) of request, presentation and challenge comes after 5, for
the transport companions (OpenID4VP), because binding across channels is a property of the
carrying protocol as much as of this data model.

## Left out, with reasons

- **A SpecTec-style single-source DSL.** It pays off for a language with hundreds of rules and an
  official test suite; for a data model with a handful of algorithms the Typst source plus
  identifiers, shapes and a Lean model gives the same guarantee that prose and model agree at a
  small fraction of the cost.
- **Moving the source to ReSpec or Bikeshed.** `site/specs/_lib/spec.typ` already emits the
  ReSpec document structure (status line, Status of This Document, normative/informative
  marking, references), and the site build renders PDF and HTML from one source. The W3C
  conventions are a matter of content, which the rewrite addresses.
- **hacspec for the Merkle cryptosuites now.** Worth doing when the cryptosuites are proposed to
  a standards body; until then the Rust implementation and the test vectors are the executable
  reference.
- **Security claims from mechanisation.** None of the devices above proves a cryptographic
  property. Soundness and zero knowledge of each proof system stay assumptions that each method
  specification names.
