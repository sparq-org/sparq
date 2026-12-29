//! sq-quly (#796): the `Store::parseShaclCompact(text, base?)` binding.
//!
//! Exposes the strict SHACL Compact Syntax (SCS) parser of `sparq-shaclc`
//! ([`sparq_shaclc::parse_strict`] — SCS text → SHACL shapes triples) to
//! JS/WASM consumers, so the site #796 playground can offer an SCS *input* mode:
//! a user types compact-syntax shapes and gets back the equivalent SHACL shapes
//! graph as RDF text (ready to feed [`Store::validate`], or to display / download).
//!
//! It reimplements NOTHING. The parse side is `sparq-shaclc`, whose parsers are
//! generated from a grammar; the deprecated hand-written parser of `sparq-shacl`
//! (feature `scs`) is not linked (#3709). The serialise side is this crate's EXISTING
//! [`Store::serialize`] engine-writer path ([`crate::serialize`], the
//! `graph_to_turtle*` machinery from #900/#923) — the binding parses SCS into a
//! shapes `Graph`, wraps it in a throwaway [`Store`], and calls straight through to
//! `serialize("turtle", …)`. So the bytes a caller gets are exactly what
//! `Store::serialize` produces over the same graph; there is no second serializer.
//!
//! This module compiles ONLY under the opt-in `scs` feature (which pulls `sparq-shaclc`
//! for the parser, `shacl` for building the shapes graph AND `serialize-rdf` for the
//! engine writer it reuses), so the default browser bundle carries zero SCS / serializer
//! code — the lean `wasm_bundle_bytes` baseline is byte-identical to before.
//!
//! ## Surface
//!
//! `parseShaclCompact(text, base?)` → the shapes graph as a **pretty Turtle**
//! string (the default output: a sorted, blank-line-separated `@prefix`-headed
//! document — the same shape `Store.serialize("turtle", true, "  ", true)`
//! emits — chosen so a UI can show a readable shapes graph straight away). Relative
//! IRIs (and the `owl:Ontology` subject) resolve against `base`; when `base` is
//! `undefined`/`null` the SCS no-`BASE` convention ([`sparq_shaclc::DEFAULT_BASE`])
//! is used. A document-level `BASE` directive overrides either. The language is the
//! strict profile: the W3C syntax and its RDF 1.2 additions, without the extended
//! constructs. An SCS parse error surfaces as the `JsError` Err arm (carrying the
//! 1-based source line), and so does a `base` that is not an absolute IRI — never a
//! silently-empty or mis-parsed document.

use oxrdf::NamedNode;
use sparq_core::Graph;
use sparq_shaclc::{parse_strict, DEFAULT_BASE};
use wasm_bindgen::prelude::*;

use crate::Store;

/// The shapes graph of an SCS document, or the message of the `JsError` to throw. Separate
/// from the binding because `JsError::new` panics natively, where the messages are tested.
fn shapes_graph(text: &str, base: Option<&str>) -> Result<Graph, String> {
    if let Some(base) = base {
        // The parser checks only the characters of `base`, and has no line to report for it.
        NamedNode::new(base).map_err(|e| format!("invalid base IRI <{base}>: {e}"))?;
    }
    let (triples, _) =
        parse_strict(text, base.unwrap_or(DEFAULT_BASE)).map_err(|e| e.to_string())?;
    Ok(sparq_shacl::graph_from_triples(triples))
}

#[wasm_bindgen]
impl Store {
    /// sq-quly (#796): parses a **SHACL Compact Syntax (SCS)** document
    /// into the equivalent SHACL **shapes graph** and returns it as a **pretty
    /// Turtle** string.
    ///
    /// `text` is an SCS document (the W3C compact syntax — `shape`/`shapeClass`,
    /// path expressions, `[min..max]`, `nodeKind`, `@`shape-refs, `param=value`,
    /// `!`/`|`, nested `{…}` and `[…]`, directives — and its RDF 1.2 additions, such
    /// as triple terms; the extended constructs of `sparq-shaclc` are refused). `base`
    /// (optional) is the absolute base IRI that relative IRIs and the `owl:Ontology`
    /// subject resolve against; pass `undefined`/`null` for the SCS no-`BASE` convention
    /// (`urn:x-base:default`). A document-level `BASE` directive overrides it.
    ///
    /// The returned Turtle is byte-for-byte what [`serialize`](Self::serialize)
    /// produces for the same graph with `("turtle", pretty=true, indent="  ",
    /// abbreviate=true)` — a sorted, blank-line-separated, `@prefix`-headed document
    /// (the `sh:` / `rdf:` / `rdfs:` / `xsd:` / `owl:` well-known prefixes are
    /// compacted). It re-parses as standard Turtle (unless the document has an ill-formed
    /// language tag such as `@e`, which only a Turtle parser refuses), and the shapes it carries
    /// validate data **identically** to the equivalent hand-written Turtle shapes —
    /// it is the same triples [`validate`](Self::validate) consumes. This is the
    /// SCS *input* counterpart for the playground's "Compact → shapes" mode.
    ///
    /// This is a **stateless** one-shot — it does not consult the receiver's stored
    /// triples (build a throwaway store with `Store.load("", "turtle")` to call it).
    /// Errors only when SCS parsing fails (a `JsError` carrying the parser's message
    /// + 1-based line) or `base` is not an absolute IRI; serialising the parsed graph
    /// is infallible. Available only
    /// when the crate is built with the OPT-IN `scs` feature (which implies `shacl`
    /// + `serialize-rdf`) — the site REPL bundle enables it; the lean default bundle
    /// does not.
    #[wasm_bindgen(js_name = parseShaclCompact)]
    pub fn parse_shacl_compact(&self, text: &str, base: Option<String>) -> Result<String, JsError> {
        let graph = shapes_graph(text, base.as_deref()).map_err(|e| JsError::new(&e))?;
        // REUSE the existing engine-writer path: wrap the shapes graph in a throwaway
        // Store and emit it through `Store::serialize` (the #900/#923 serializer),
        // rather than rolling a second serialiser. Pretty Turtle, 2-space indent,
        // abbreviate on; `prefixes = None` (sq-l5kr serialize signature)
        // selects the engine's well-known defaults — the readable default a UI can
        // show straight away, byte-for-byte the prior 4-arg default-prefix output.
        let shapes_store = Store { graph };
        shapes_store.serialize("turtle", true, Some("  ".to_string()), true, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A small SCS document exercising the common shapes-graph constructs: a node
    // shape with a target class, a property shape with a path, datatype and a
    // `[min..max]` cardinality, and a `nodeKind`. The parser + serialiser run
    // natively (the `Ok` arm never touches `JsError::new`), so the round-trip
    // contract is tested here without a wasm runtime — mirroring the other wasm
    // bindings' native-test convention. The error messages are tested on
    // `shapes_graph`; the `JsError` that carries them is covered by the wasm32
    // `tests/web.rs::scs_parse_error_is_err`.
    const SCS: &str = "\
PREFIX ex: <http://example.org/>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

shapeClass ex:Person {
\tex:name xsd:string [1..1] .
\tex:age xsd:integer .
}
";

    /// `parseShaclCompact` parses an SCS document and returns the shapes graph as a
    /// Turtle string that (a) re-parses, and (b) carries the key shape triples — the
    /// `sh:NodeShape` type, the target class, and the property paths — i.e. the
    /// load-bearing invariant that the SCS *input* yields the real shapes graph.
    #[test]
    fn parse_scs_round_trips_to_shapes_graph() {
        let store = Store::load("", "turtle").unwrap();
        let ttl = store.parse_shacl_compact(SCS, None).unwrap();

        // The output re-parses as standard Turtle.
        let g = Graph::load_str(&ttl, "turtle").unwrap();
        assert!(!g.is_empty(), "shapes graph is non-empty: {ttl}");

        // Key shape triples are present (the SCS produced the real SHACL shapes).
        // `shapeClass` => the node shape IS the target class, typed as both
        // sh:NodeShape and rdfs:Class with an implicit sh:targetClass of itself.
        assert!(
            ttl.contains("sh:NodeShape"),
            "node shape type present: {ttl}"
        );
        assert!(
            ttl.contains("<http://example.org/Person>"),
            "the Person shape IRI is present: {ttl}"
        );
        // The two property paths surface.
        assert!(
            ttl.contains("<http://example.org/name>"),
            "ex:name property path present: {ttl}"
        );
        assert!(
            ttl.contains("<http://example.org/age>"),
            "ex:age property path present: {ttl}"
        );
        // The datatype constraint and the `[1..1]` cardinality reached the graph.
        assert!(ttl.contains("xsd:string"), "sh:datatype present: {ttl}");

        // Parity — the binding reuses `Store::serialize` and adds NO reformatting: its
        // output is byte-identical to what the engine writer
        // `graph_to_turtle_pretty_with(.., abbreviate=true)` it documents makes of the
        // shapes graph. (The parser numbers its blank nodes from zero for each document,
        // so a second parse has the same labels.)
        use sparq_engine::serialize::{
            default_prefixes, graph_to_turtle_pretty_with, PrettyOptions,
        };
        let via_engine = graph_to_turtle_pretty_with(
            &shapes_graph(SCS, None).unwrap(),
            &default_prefixes(),
            &PrettyOptions {
                indent: "  ".to_string(),
                abbreviate: true,
            },
        );
        assert_eq!(
            ttl, via_engine,
            "the binding's output must equal the documented engine writer"
        );
    }

    /// The parsed shapes graph VALIDATES data identically to hand-written Turtle
    /// shapes — the real end-to-end invariant: an SCS `[1..1]` minCount on ex:name
    /// flags a node missing that property. Drives `sparq_shacl::validate` directly
    /// (the SCS parse + the validate engine), the genuine path the playground wires.
    #[test]
    fn parsed_scs_shapes_drive_validation() {
        let shapes = shapes_graph(SCS, None).unwrap();
        // ex:bob is an ex:Person with an age but NO name — the [1..1] on ex:name is a
        // minCount 1 violation.
        let data = Graph::load_str(
            "@prefix ex: <http://example.org/> . ex:bob a ex:Person ; ex:age 7 .",
            "turtle",
        )
        .unwrap();
        let report = sparq_shacl::validate(&data, &shapes);
        assert!(
            !report.conforms,
            "missing ex:name must violate the SCS [1..1] minCount"
        );
        assert!(
            report
                .results
                .iter()
                .any(|r| r.source_component.contains("MinCount")),
            "a minCount violation must be present: {:?}",
            report.results
        );
    }

    /// A document-level `BASE` directive (and the `base` argument default) resolve
    /// relative IRIs: the SCS `BASE` wins, then the argument, then the default base.
    #[test]
    fn parse_scs_respects_base() {
        let store = Store::load("", "turtle").unwrap();
        let arg = || Some("http://arg.example/".to_string());
        let scs = "BASE <http://b.example/>\nshape <#S> {\n}\n";
        let ttl = store.parse_shacl_compact(scs, None).unwrap();
        assert!(
            ttl.contains("<http://b.example/#S>"),
            "document BASE resolves the relative shape IRI: {ttl}"
        );
        assert_eq!(
            store.parse_shacl_compact(scs, arg()).unwrap(),
            ttl,
            "document BASE wins over the argument"
        );
        // The explicit `base` argument is used when the document declares no BASE.
        let scs2 = "shape <#T> {\n}\n";
        let ttl2 = store.parse_shacl_compact(scs2, arg()).unwrap();
        assert!(
            ttl2.contains("<http://arg.example/#T>"),
            "the base argument resolves the relative shape IRI: {ttl2}"
        );
        let ttl3 = store.parse_shacl_compact(scs2, None).unwrap();
        assert!(
            ttl3.contains("<urn:x-base:default#T>"),
            "the default base resolves the relative shape IRI: {ttl3}"
        );
    }

    fn message(text: &str, base: Option<&str>) -> String {
        match shapes_graph(text, base) {
            Ok(graph) => panic!("{} triples from {text:?}, base {base:?}", graph.len()),
            Err(message) => message,
        }
    }

    #[test]
    fn errors_name_the_line() {
        let syntax = message(
            "PREFIX ex: <http://e/>\nshape ex:S {\n\tex:p [1..] .\n}\n",
            None,
        );
        assert!(syntax.contains("line 3"), "{syntax}");
        let prefix = message("PREFIX ex: <http://e/>\nshape nope:S {\n}\n", None);
        assert!(prefix.contains("line 2"), "{prefix}");
        let end = message("shape <S> {\n\n", None);
        assert!(end.contains("line 3"), "{end}");
    }

    #[test]
    fn a_base_that_is_not_an_absolute_iri_is_an_error() {
        for base in [
            "",
            "rel/path",
            "//host/path",
            "http://e/a b",
            "http://e/<x>",
        ] {
            // also where the document has its own
            for doc in ["shape <S> {\n}\n", "BASE <http://e/>\n"] {
                let message = message(doc, Some(base));
                assert!(
                    message.starts_with(&format!("invalid base IRI <{base}>")),
                    "{message}"
                );
            }
        }
    }

    /// `parseShaclCompact` reads the strict profile only.
    #[test]
    fn extended_constructs_are_refused() {
        for (doc, line) in [
            // annotation list
            ("shape <S> ;\n  <p> 1\n{\n}\n", "line 1"),
            // property escape
            ("shape <S> {\n  <p> % <q> 1 % .\n}\n", "line 2"),
            // Turtle statement
            ("shape <S> {\n}\n<S> <p> 1 .\n", "line 3"),
            // `a`
            ("shape <S> {\n  a IRI .\n}\n", "line 2"),
        ] {
            assert!(
                sparq_shaclc::parse_extended(doc, DEFAULT_BASE).is_ok(),
                "not an extended document: {doc}"
            );
            let message = message(doc, None);
            assert!(message.contains(line), "{message}\n{doc}");
        }
    }
}
