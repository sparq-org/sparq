# sparq patches on top of oxrdfxml 0.2.3

`src` and `README.md` are those of the `oxrdfxml-0.2.3` crate from crates.io, laid out by rustfmt,
with the changes below. The root `[patch.crates-io]` table routes every use of `oxrdfxml` 0.2 here.
The published crate has no licence text, so `LICENSE-MIT` and `LICENSE-APACHE` are copied from the
upstream repository. `Cargo.toml` leaves out the lint settings.

`crates/sparq-core/tests/rdfxml_forms.rs` covers the parser and
`crates/sparq-server/tests/graph_serializer_oracle.rs` the serializer.

`crates/sparq-core/src/rdfxml.rs` reads most documents of the loaders in `sparq-core` itself, exactly
as this parser does. After a change here, run its tests, which compare the two.

`crates/sparq-core/src/untrusted/rdfxml.rs` limits the memory that a document can take before this
parser reads it, by counting what the parser would copy. A change of the parser must keep that count
an upper bound. It also has to hold for the published crate, because a sparq crate from crates.io
depends on that one and doesn't have the changes.

## Parser (`src/parser.rs`)

1. **Refuse a document that is not complete.** The end of the input inside of an element, a document
   without an element, and a second root element are errors. 0.2.3 gave the triples up to there.
2. **Read a text as one.** Comments, processing instructions and CDATA sections divide a text into
   several events. 0.2.3 refused the second part, or lost the white space before it.
3. **Normalise white space as XML does.** A line break of Windows (`\r\n`) or a single `\r` is `\n`,
   and a line break or tab in an attribute is a space. A character reference stays as it is.
4. **Make a node for `rdf:type` alone.** `<ex:p rdf:type="…"/>` has a blank node as its object. 0.2.3
   gave an empty string and lost the type.
5. **Pass on `its:dir`,** also to property attributes, and end it with `its:dir=""`. In the same way,
   `xml:lang=""` ends the language.
6. **Resolve a relative `xml:base`** against the base IRI around it. 0.2.3 refused it.
7. **Read RDF attributes without a prefix** (`about`, `ID`, `resource`, `parseType`, `type`,
   `version`) as those of RDF. 0.2.3 refused them. The specification still requires them, except for
   `version`, which is new in RDF 1.2.
8. **Refuse attributes where the grammar doesn't allow them,** such as `rdf:about` on a property,
   `rdf:resource` on a node, or anything next to `rdf:parseType` that it would hide. 0.2.3 dropped
   them. The same attribute under two names is an error as well.
9. **Read an unknown `rdf:parseType` as `Literal`,** as the specification says. 0.2.3 dropped the
   triple. An XML literal can be empty.
10. **Write XML literals as [Exclusive XML Canonicalization](https://www.w3.org/TR/xml-exc-c14n/)
    does,** with comments. The W3C tests expect this form since July 2026. An element declares only
    the namespaces that its own names use, and none that an element of the literal around it has
    declared already. Namespaces and attributes have a fixed order, comments and processing
    instructions stay, and no reference to an entity of the document is left. A prefix without a
    declaration is an error. 0.2.3 repeated every namespace in scope, used or not, in each element
    directly inside the literal.
11. **Read all entities.** A value can stand in single quotes, the first definition of a name counts,
    a definition in a comment is none, and `%name;` is another entity than `&name;`.

## Serializer (`src/serializer.rs`)

12. **Write a type as a property** if it can't be the name of an element: its end is no XML name, or
    RDF/XML reserves it.
13. **Refuse a predicate that can't be the name of an element.** 0.2.3 wrote a document that no XML
    parser reads. The reserved names now include `rdf:version`, `rdf:annotation`,
    `rdf:annotationNodeID`, `rdf:aboutEach`, `rdf:aboutEachPrefix` and `rdf:bagID`.
14. **Rename blank nodes** whose label is no XML name, such as `_:0`. Two nodes never get one label.
15. **Write `\r` as `&#xD;`,** and refuse the characters that XML 1.0 can't hold.

## Upstream

Not yet offered upstream; `docs/upstream-proposals.md` § F has the drafts. oxrdfxml 0.2.6 has changes
2 and 3, the single quotes of change 11 and the `\r` of change 15, and none of the others. Remove this
directory and the `[patch.crates-io]` line once a release has all of them.
