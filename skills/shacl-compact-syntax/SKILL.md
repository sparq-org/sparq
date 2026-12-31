---
name: shacl-compact-syntax
description: Parse or write SHACL Compact Syntax (SHACL-C/SCS) shapes with the opt-in sparq-shaclc Rust crate. Use when converting strict W3C CG syntax or shaclc-js extended syntax to oxrdf triples, building a sparq-shacl validation graph, handling typed source errors, using the generated streaming parser, or faithfully serialising an expressible shapes graph back to compact syntax.
---

# SHACL Compact Syntax

Use `sparq-shaclc` as a separate opt-in parser/writer crate. Its crate-root API
emits `oxrdf::Triple` values; add `sparq-shacl` only when the resulting shapes
must be validated against data.

With the `scs` feature on `sparq-wasm`, the raw wasm instance method
`store.parseShaclCompact(text, base?)` calls `parse_strict` and returns Turtle
(see the `javascript-wasm` skill). The hand-written parser
behind the `scs` feature of `sparq-shacl` (`parse_scs`, `parse_scs_to_graph`) is
deprecated and stays for one more release. To move from it, call `parse_strict` and
pass the triples to `sparq_shacl::graph_from_triples`, as below. For documents that
both parsers read, these things differ:

- Blank nodes are labelled `b0`, `b1`, … from the start of each document, so rename
  them before you merge the triples of two documents.
- A minimum count below zero, or a zero with a sign or more digits (`[-1..2]`,
  `[00..2]`), states no `sh:minCount`.
- The point directly after an integer ends the constraint (`hasValue=1.class=ex:C .`).
  The deprecated parser reads the decimal `1.` there.

<!-- PR #2136: public usage surface for sparq-shaclc. -->

## Parse shapes

In a sibling crate under `crates/`, use these dependencies in `Cargo.toml`.

```toml
[dependencies]
sparq-core = { path = "../sparq-core" }
sparq-shaclc = { path = "../sparq-shaclc" }
sparq-shacl = { path = "../sparq-shacl" } # only for validation/Graph conversion
```

Parse strict SHACL-C and turn the triples into a validation-ready shapes graph:

```rust
use sparq_core::Graph;
use sparq_shaclc::{parse_strict, DEFAULT_BASE};

let source = r#"
PREFIX ex: <http://example.org/>
shape ex:PersonShape -> ex:Person {
  ex:name [1..1] xsd:string .
}
"#;

let (triples, outcome) = parse_strict(source, DEFAULT_BASE)?;
let shapes = sparq_shacl::graph_from_triples(triples);
let data = Graph::load_str("@prefix ex: <http://example.org/> . ex:a a ex:Person .", "turtle")
    .expect("valid Turtle data");
let report = sparq_shacl::validate(&data, &shapes);
assert!(!report.conforms);
assert_eq!(outcome.base, DEFAULT_BASE);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Supply an absolute IRI for `base`. The parser checks its characters only.
A document `BASE` directive overrides it for following IRIs. Resolution removes
dot segments from reference paths. Characters excluded from `IRIREF` are
rejected even when escaped. `Outcome` returns the final base and
prefixes in declaration order, with `rdf`, `rdfs`, `sh`, `xsd`, and `owl` first.

## Choose a profile

Use the explicit dispatcher when the input profile is selected at runtime:

```rust
use sparq_shaclc::{parse, Profile, DEFAULT_BASE};

let profile = Profile::Extended;
let (triples, outcome) = parse(source, DEFAULT_BASE, profile)?;
# Ok::<(), sparq_shaclc::ShaclcError>(())
```

- `Profile::Strict` / `parse_strict` accepts the W3C Community Group surface
  plus the RDF 1.2 layer supported by the crate. As in the W3C grammar,
  `uniqueLang`, `lessThan`, `lessThanOrEquals`, `qualified*`, `reifierShape` and
  `reificationRequired` are property-level only.
- `Profile::Extended` / `parse_extended` additionally accepts shaclc-js
  extensions such as annotation lists, `% ... %` property escapes, trailing
  Turtle statements, and the `a` keyword.
- Do not use extended mode as a fallback for input that must be strict; strict
  mode rejects those extensions by construction.

A bare IRI in a property shape is a datatype when RDF 1.2 Concepts lists it as
one (`xsd:date`, `rdf:JSON`), a class otherwise; write `datatype=ex:Custom` for
any other datatype. The language is specified in
`site/specs/shacl-compact-extended.typ`.

`ShaclcError` exposes 1-based `line` and byte-counted `column`, an optional
stable `code` such as `UNDECLARED_PREFIX`, and a human-readable `message`.
An excluded character in `base` gives `INVALID_CODEPOINT` at line and column zero.
Both profiles accept valid documents with up to 64 brackets open at once
(`sparq_shaclc::MAX_NESTING`). Count each `{`, `(`, `[` or `<<(` token once.
Deeper input can fail with code `MAXDEPTH`.

## Write compact syntax

Pass the parse outcome back to the residual-consumption writer:

```rust
use sparq_shaclc::{write, Profile};

let compact = write(
    &triples,
    Some(&outcome.base),
    &outcome.prefixes,
    Profile::Strict,
)?;
# Ok::<(), sparq_shaclc::ShaclcWriteError>(())
```

Writing is all-or-nothing. `ShaclcWriteError::residual` contains the triples
the writer could not write. If `missing_ontology` is true, the whole graph lacks
an IRI without a fragment typed `owl:Ontology`. Otherwise, the
message counts even triples too deeply nested to copy. Retry without the
residual only if a document IRI remains.

Both profiles refuse an IRI that would change on parsing. The writer reserves
one level for the shape body and may refuse a graph at triple depth 64 or
greater. Count blank nodes from an IRI to the subject (one per list), then
add the nested triple terms in the object.

## Stream generated terms

Use `sparq_shaclc::raw::shaclc12` or `raw::shaclc12ext` only when callback or
chunked push parsing is required. These modules expose their generated term
model, `parse`, and `PushParser`; the crate-root functions are preferable when
the consumer needs `oxrdf::Triple` values.

Keep SHACL validation concerns in the `shacl-validation` skill. This crate
parses and writes shapes; it does not validate data itself.
