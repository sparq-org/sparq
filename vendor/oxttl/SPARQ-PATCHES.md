# sparq patches on top of oxttl 0.2.3

`src` and `README.md` are those of the `oxttl-0.2.3` crate from crates.io, with the five
changes below. The root `[patch.crates-io]` table routes every use of `oxttl` 0.2 here, and
`fuzz` and `gui/src-tauri` have the same line because they are workspaces of their own. The
published crate has no licence text, so `LICENSE-MIT` and `LICENSE-APACHE` are copied from the
upstream repository at the commit of the release. `Cargo.toml` leaves out the lint settings.

Changes 1, 2, 4 and 5 accept valid documents that 0.2.3 refuses. Change 3 corrects the triples
of a valid document. `crates/sparq-conformance/tests/rdf12_turtle_forms.rs` covers all of them.

A sparq crate from crates.io depends on the published `oxttl` and doesn't have the changes.

## 1. Read an anonymous blank node as a reifier

`src/terse.rs`, `TriGState::Reifier`. `reifier ::= '~' (iri | BlankNode)?`, and `BlankNode`
includes `ANON`, so `<a> <b> <c> ~ [] .` is valid. The message about `[` followed by a property
list now names reifiers too.

## 2. Read long strings in triple terms and reified triples

`src/terse.rs`, `TriGState::ReifiedTripleObject`. A string between three quotation marks was
refused as the object inside `<<( … )>>` and `<< … >>`.

## 3. Give each annotation block a reifier of its own

`src/terse.rs`, `TriGState::AnnotationBlock` and `AnnotationEnd`. The end of a block clears the
current reifier, so in `<a> <b> <c> ~ <r> {| <p> 1 |} {| <p> 2 |}` the second block belongs to a
fresh blank node. 0.2.3 attached it to `<r>`, or to a reifier inside of the first block.

## 4. Keep the end of a name with an escape

`src/lexer.rs`, `recognize_optional_pn_local`. At the end of the input, the part of a local name
after its last escape was lost, so `<a> <b> ex:c\~d.` was refused if nothing followed the dot.

## 5. Read a blank node label with dots in a row

`src/lexer.rs`, `recognize_blank_node_label`, taken from oxttl 0.2.6. `_:a..b` is one label.

## Upstream

Not yet offered upstream; `docs/upstream-proposals.md` § E has the drafts. oxttl 0.2.6 has
change 5 and none of the others. Remove this directory and the three `[patch.crates-io]` lines
once a release has all of them.
