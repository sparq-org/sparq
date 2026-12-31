#![cfg(feature = "serialize-rdf")]

use oxrdf::{BlankNode, Literal, NamedNode, Term, Triple};
use serde_json::{json, Value};
use sparq_core::Graph;
use sparq_engine_serialize::serialize::{
    prefixes_from_pairs, write_jsonld, write_jsonld_document, write_turtle, write_turtle_pretty,
    JsonLdDocument, JsonLdForm, JsonLdOptions, NoopLoader, Prefixes, PrettyOptions,
};

fn iri(text: &str) -> NamedNode {
    NamedNode::new(text).unwrap()
}

#[test]
fn empty_graph_prefix_follows_the_graph_name() {
    use sparq_engine_serialize::serialize::{write_trig, write_trig_pretty};

    let name = Term::from(iri("http://graphs/empty"));
    let graphs = [(Some(&name), &[] as &[Triple])];
    let prefixes = prefixes_from_pairs([("g", "http://graphs/")]);
    assert!(write_trig(&graphs, &prefixes).is_empty());
    assert!(write_trig_pretty(&graphs, &prefixes, &PrettyOptions::default()).is_empty());
    let out = write_jsonld(&graphs, JsonLdForm::Compacted, &prefixes);
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["@context"]["g"], "http://graphs/");
    assert_eq!(doc["@graph"], json!([{"@id":"g:empty", "@graph":[]}]));
}

#[test]
fn jsonld_merges_default_graph_slices() {
    let a = [Triple::new(iri("urn:s"), iri("urn:p"), iri("urn:a"))];
    let b = [Triple::new(iri("urn:s"), iri("urn:p"), iri("urn:b"))];
    let name = Term::from(iri("urn:g"));
    for form in [
        JsonLdForm::Expanded,
        JsonLdForm::Flattened,
        JsonLdForm::Compacted,
    ] {
        for named in [false, true] {
            let mut graphs = vec![(None, a.as_slice()), (None, b.as_slice())];
            if named {
                graphs.insert(1, (Some(&name), b.as_slice()));
            }
            let out = write_jsonld(&graphs, form, &Prefixes::new());
            let doc: Value = serde_json::from_str(&out).unwrap();
            let nodes = doc.get("@graph").unwrap_or(&doc);
            assert_eq!(
                nodes[0]["urn:p"],
                json!([{"@id": "urn:a"}, {"@id": "urn:b"}]),
                "{out}"
            );
            let back = Graph::load_dataset(&out, "jsonld").unwrap();
            assert_eq!(back.len(), 2);
            assert_eq!(back.named().len(), usize::from(named));
        }
    }
}

#[test]
fn jsonld_prefers_longest_namespace_then_first_label() {
    let triples = [Triple::new(
        iri("http://ex/nsShort"),
        iri("http://ex/nsLongEnoughLocalPart"),
        iri("http://ex/ns"),
    )];
    let prefixes = prefixes_from_pairs([
        ("a", "http://ex/ns"),
        ("b", "http://ex/ns"),
        ("z", "http://ex/"),
    ]);
    let out = write_jsonld(&[(None, &triples)], JsonLdForm::Compacted, &prefixes);
    let doc: Value = serde_json::from_str(&out).unwrap();
    let node = &doc["@graph"][0];
    assert_eq!(node["@id"], "a:Short");
    assert_eq!(node["a:LongEnoughLocalPart"][0]["@id"], "z:ns");
    assert!(doc["@context"].get("b").is_none());
}

#[test]
fn compacted_types_keep_both_iris_in_order() {
    let rdf_type = iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let triples = [
        Triple::new(iri("urn:s"), rdf_type.clone(), iri("http://ex/nsA")),
        Triple::new(iri("urn:s"), rdf_type, iri("http://ex/B")),
    ];
    let prefixes = prefixes_from_pairs([("a", "http://ex/"), ("z", "http://ex/ns")]);
    let out = write_jsonld(&[(None, &triples)], JsonLdForm::Compacted, &prefixes);
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["@graph"][0]["@type"], json!(["z:A", "a:B"]));
    assert_eq!(Graph::load_str(&out, "jsonld").unwrap().len(), 2);
}

#[test]
fn pretty_triple_term_keeps_plain_strings_and_separate_prefixes() {
    let inner = Triple::new(
        iri("urn:x"),
        iri("http://ex/p"),
        Literal::new_simple_literal("a\rb"),
    );
    let triples = [Triple::new(
        iri("urn:s"),
        iri("urn:q"),
        Term::Triple(Box::new(inner)),
    )];
    let prefixes = prefixes_from_pairs([("u", "urn:"), ("e", "http://ex/")]);
    let mut opts = PrettyOptions::default();
    assert_eq!(
        write_turtle_pretty(&triples, &prefixes, &opts),
        "@prefix e: <http://ex/> .\n@prefix u: <urn:> .\n\nu:s\n  u:q <<( u:x e:p \"a\\rb\" )>> ."
    );
    opts.abbreviate = false;
    assert_eq!(
        write_turtle_pretty(&triples, &prefixes, &opts),
        "<urn:s>\n  <urn:q> <<( <urn:x> <http://ex/p> \"a\\rb\" )>> ."
    );
}

#[test]
fn directional_literal_uses_its_own_datatype_prefix() {
    use sparq_engine_serialize::serialize::graph_to_turtle_with;

    let graph = Graph::load_str(r#"<urn:s> <urn:p> "س\t\"\n"@ar--rtl ."#, "turtle").unwrap();
    let prefixes = prefixes_from_pairs([
        ("dir", "http://www.w3.org/1999/02/22-rdf-syntax-ns#dir"),
        ("plain", "http://www.w3.org/1999/02/22-rdf-syntax-ns#lang"),
    ]);
    let out = graph_to_turtle_with(&graph, &prefixes);
    assert!(out.contains("@prefix dir:"), "{out}");
    assert!(!out.contains("@prefix plain:"), "{out}");
    assert!(out.contains("\"س\t\\\"\\n\"@ar--rtl"), "{out}");
}

#[test]
fn turtle_ignores_invalid_prefix_labels() {
    let triples = [Triple::new(
        iri("http://ex/s"),
        iri("http://ex/p"),
        iri("http://ex/o"),
    )];
    for label in ["_", "1x", "a:b", "bad label", "x."] {
        let prefixes = prefixes_from_pairs([(label, "http://ex/")]);
        for out in [
            write_turtle(&triples, &prefixes),
            write_turtle_pretty(&triples, &prefixes, &PrettyOptions::default()),
        ] {
            assert!(!out.contains("@prefix"), "{out}");
            assert_eq!(Graph::load_str(&out, "turtle").unwrap().len(), 1);
        }
    }
}

#[test]
fn empty_graph_name_stays_linked_to_list_cell() {
    let rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    let cell = BlankNode::new("cell").unwrap();
    let name = Term::from(cell.clone());
    let triples = [
        Triple::new(iri("urn:s"), iri("urn:p"), cell.clone()),
        Triple::new(
            cell.clone(),
            iri(&format!("{rdf}first")),
            Literal::new_simple_literal("x"),
        ),
        Triple::new(cell, iri(&format!("{rdf}rest")), iri(&format!("{rdf}nil"))),
    ];
    let out = write_jsonld_document(
        &[(None, &triples), (Some(&name), &[])],
        JsonLdDocument::Expanded,
        &JsonLdOptions::default(),
        &NoopLoader,
    )
    .unwrap();
    let nodes: Vec<Value> = serde_json::from_str(&out).unwrap();
    let graph = nodes.iter().find(|n| n["@id"] == "_:cell").unwrap();
    assert_eq!(graph["@graph"], json!([]));
    assert_eq!(graph[format!("{rdf}first")][0]["@value"], "x", "{out}");
    let subject = nodes.iter().find(|n| n["@id"] == "urn:s").unwrap();
    assert_eq!(subject["urn:p"][0]["@id"], "_:cell");
}

#[test]
fn compact_pretty_preserves_native_false() {
    use sparq_engine_serialize::serialize::{
        graph_to_jsonld_compact_pretty, parse_context_json, JsonLdPrettyOptions,
    };

    let graph = Graph::load_str("<urn:s> <urn:active> false .", "turtle").unwrap();
    let context = parse_context_json(r#"{"active":"urn:active"}"#).unwrap();
    let opts = JsonLdPrettyOptions {
        indent: "\t".into(),
    };
    let out = graph_to_jsonld_compact_pretty(&graph, &context, &opts);
    let doc: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(doc["active"], json!(false), "{out}");
    assert!(out.contains("\n\t\"active\": false"), "{out}");
}

#[test]
fn framed_type_maps_preserve_scoped_terms_and_sets() {
    use sparq_engine_serialize::serialize::{graph_to_jsonld_framed, parse_context_json};

    let graph = Graph::load_str(
        "<urn:root> <urn:child> <urn:c> . <urn:c> <urn:item> <urn:i> . \
         <urn:i> a <urn:T> ; <urn:label> \"kept\" .",
        "turtle",
    )
    .unwrap();
    let template = r#"{
          "@context": [{
            "child": {"@id":"urn:child","@container":"@set","@context":{
              "item":{"@id":"urn:item","@container":CONTAINER},
              "label":"urn:label"
            }}
          }],
          "@id":"urn:root"
        }"#;
    for (container, set) in [(r#"["@type"]"#, false), (r#"["@type","@set"]"#, true)] {
        let frame = parse_context_json(&template.replace("CONTAINER", container)).unwrap();
        let out = graph_to_jsonld_framed(&graph, &frame);
        let doc: Value = serde_json::from_str(&out).unwrap();
        let items = &doc["child"][0]["item"];
        assert_eq!(items.is_array(), set, "{out}");
        let item = if set { &items[0] } else { items };
        assert_eq!(item["@type"], "urn:T", "{out}");
        assert_eq!(item["label"], "kept", "{out}");
        assert_eq!(Graph::load_str(&out, "jsonld").unwrap().len(), 4);
    }
}
