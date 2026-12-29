# SHACL Compact Syntax (1.2, extended) Estate Recon

> Grounding for `site/specs/shacl-compact-extended.typ` (issue #2722, parent #2566).
> Checked 2026-12-24 against the code on this branch and the external documents below.
> Design history lives in
> [`research/shacl-compact-and-shuttle-parsers-2026-07.md`](../shacl-compact-and-shuttle-parsers-2026-07.md).

## What exists in the repository

| Item | Where | Evidence |
| --- | --- | --- |
| Source grammar, one file for both profiles | `crates/sparq-shaclc/grammar/shaclc12ext.shuttle` | `tests/provenance_drift.rs` pins it to the generated parsers |
| Strict and extended parsers | `src/raw/shaclc12.rs`, `src/raw/shaclc12ext.rs` (generated) | `tests/conformance.rs`: each fixture against Turtle read by `oxttl` |
| Strict rejection of the four extensions | the strict parse tables lack them | every `tests/fixtures/extended/` document is rejected |
| Writer for both profiles | `write()` in `src/lib.rs` | `tests/roundtrip.rs`, `tests/random_documents.rs`, `tests/nesting.rs`, `tests/writer_contract.rs` |
| A second, hand-written parser | `crates/sparq-shacl/src/scs.rs`, feature `scs` | `tests/differential_scs.rs` compares the two |

`scs` covers the W3C surface only: no triple terms, directional strings,
`TripleTerm`, `reifierShape`, `reificationRequired`, and no extension.

## What the W3C drafts contain

| Document | Version read | Finding |
| --- | --- | --- |
| SHACL 1.2 Compact Syntax | Editor's Draft; `w3c/data-shapes` commit `57c85327f248f07e5becc76f8c318100a561788e` (2025-10-30), the last to touch `shacl12-cs/` when read at `81ce3541fee862689146945a6b65abb50f60f2b00` | never published under `w3.org/TR`; an ANTLR grammar, an RDF mapping and 32 test pairs; none of the RDF 1.2 terms, no reification keyword, no extension |
| SHACL 1.2 Core | Working Draft, 17 December 2026 | defines `sh:TripleTerm`, `sh:reifierShape`, `sh:reificationRequired`; restricts which parameters a node shape may carry |
| SHACL 1.2 SPARQL-Related Features | Working Draft, 19 November 2026 | its constraints have no compact form in any version |
| RDF 1.2 Turtle | Working Draft, 18 December 2026 | source of the `<<( … )>>` and `@ar--rtl` notations |
| RDF 1.2 Concepts | Candidate Recommendation Draft, 16 November 2026 | section 5.1 lists the XSD types compatible with RDF |

So the grammar's RDF 1.2 additions and its four extensions are proposals of this
project; everything else restates the Editor's Draft.

## Where the code differed

Corrected on this branch, each with a fixture or test. The first is a deliberate
difference from the Editor's Draft; the others now agree with it:

- a bare IRI became `sh:datatype` for 19 datatypes only, so `ex:born xsd:date`
  constrained a class. The draft names "the RDF datatypes supported by SPARQL 1.1",
  which also lack `xsd:date` (SPARQL 1.1 Query, section 17.1). The registry now holds
  the table in section 5.1 of RDF 1.2 Concepts and the datatypes of the `rdf` namespace;
- an empty array produced a malformed list, not `rdf:nil`;
- `IMPORTS` kept a relative IRI relative;
- a range of the name characters began at U+8C48 instead of U+F900;
- a node shape accepted the parameters SHACL Core allows on property shapes only.

Other differences, all stated in the specification: ill-formed shapes are not
checked; `owl` is predeclared; an
IRI may contain `=`; prefixed names admit supplementary-plane letters; the
`owl:imports` subject is the base in force at the directive; the ontology IRI has no
fragment; an escape in an IRI
may not denote an excluded character; a parser may reject nesting beyond 64 open
brackets.

## Left open

The grammar file records one undecided point: whether `reifierShape` should also
accept `@ex:Shape` and an inline body, as a property atom does. The code accepts an
ordinary value only, and the specification says so.
