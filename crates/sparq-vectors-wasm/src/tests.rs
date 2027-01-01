use super::*;
use serde_json::{json, Value};
use sparq_vectors::{nearest_term_exact, query_vec};

const DATA: &str = r#"
    @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
    <urn:z> rdfs:label "Zulu" .
    <urn:a> rdfs:label "Alpha" .
    <urn:x> <urn:p> <urn:y> .
"#;
const VECTORS: &str =
    r#"{"urn:z":[1,0],"urn:a":[1,0],"urn:x":[1,0],"urn:y":[-1,0],"urn:missing":[1,1]}"#;

fn fixture() -> Value {
    serde_json::from_str(include_str!("../tests/fixtures/surface-vector.json")).unwrap()
}

fn id(graph: &Graph, iri: &str) -> sparq_core::dict::Id {
    graph.id_of(&NamedNode::new(iri).unwrap().into()).unwrap()
}

#[test]
fn site_queries_match_direct_calls_and_captured_terms() {
    let sample = fixture();
    let data = sample["data"].as_str().unwrap();
    let mut dataset = VectorDataset::load(data, "ntriples").unwrap();
    let stats = dataset.replace(&sample["vectors"].to_string()).unwrap();
    assert_eq!(
        stats,
        Stats {
            dimension: 2,
            loaded: 5,
            not_in_data: 0
        }
    );
    let graph = Graph::load_str(data, "ntriples").unwrap();
    let mut store = VectorStore::create("", 2).unwrap();
    for (iri, v) in sample["vectors"].as_object().unwrap() {
        let vector: Vec<f32> = serde_json::from_value(v.clone()).unwrap();
        store.put(id(&graph, iri), &vector).unwrap();
    }
    for query in sample["queries"].as_array().unwrap() {
        let sparql = query["sparql"].as_str().unwrap();
        let direct = query_vec(&graph, sparql, &store).unwrap();
        let result: Value = serde_json::from_str(&dataset.run(sparql).unwrap()).unwrap();
        let expected: Value =
            serde_json::from_str(&sparq_engine::json::to_sparql_json(&direct)).unwrap();
        assert_eq!(result, expected);
        assert_eq!(result["head"]["vars"], query["vars"]);
        let rows: Vec<Vec<String>> = direct
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|t| t.as_ref().unwrap().to_string())
                    .collect()
            })
            .collect();
        assert_eq!(json!(rows), query["rows"]);
    }
}

#[test]
fn label_hashes_match_the_crate_and_the_site() {
    let sample = fixture();
    let data = sample["labels"].as_str().unwrap();
    let bolt = &sample["bolt"];
    let mut dataset = VectorDataset::load(data, "turtle").unwrap();
    assert_eq!(
        dataset.embed(64.0).unwrap(),
        bolt["embedded"].as_u64().unwrap() as usize
    );
    let iri = "http://example.org/bolt";
    let hits = dataset.neighbours(iri, 4.0).unwrap();
    let graph = Graph::load_str(data, "turtle").unwrap();
    let mut store = VectorStore::create("", 64).unwrap();
    embed_labels(&graph, &mut store, &HashEmbedder::new(64)).unwrap();
    let term = NamedNode::new(iri).unwrap().into();
    let direct = nearest_term_exact(&store, &graph, &term, 4);
    assert_eq!(bolt["seed"], term.to_string());
    assert_eq!(hits.len(), direct.len());
    assert_eq!(hits.len(), bolt["neighbours"].as_array().unwrap().len());
    for (i, (hit, (term, score))) in hits.iter().zip(direct).enumerate() {
        assert_eq!(format!("<{}>", hit.iri), term.to_string());
        assert_eq!(hit.score, score);
        let captured = &bolt["neighbours"][i];
        assert_eq!(captured["term"], term.to_string());
        assert_eq!(captured["cosine"].as_f64().unwrap() as f32, score);
    }
    assert_eq!(hits[0].label.as_deref(), Some("Usain Bolt Junior"));
}

#[test]
fn exact_order_seed_exclusion_and_replacement() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    assert!(dataset.neighbours("urn:x", 2.0).is_err());
    assert_eq!(
        dataset.replace(VECTORS).unwrap(),
        Stats {
            dimension: 2,
            loaded: 4,
            not_in_data: 1
        }
    );
    let first = dataset.neighbours("urn:x", 1.0).unwrap();
    assert_eq!(first[0].iri, "urn:a");
    let all = dataset.neighbours("urn:x", u32::MAX as f64).unwrap();
    assert_eq!(
        all.iter().map(|h| h.iri.as_str()).collect::<Vec<_>>(),
        ["urn:a", "urn:z", "urn:y"]
    );
    assert_eq!(all[0], first[0]);
    assert_eq!(all[0].label.as_deref(), Some("Alpha"));
    assert_eq!(all[2].label, None);
    assert_eq!(all[2].score, -1.0);
    assert!(dataset.neighbours("urn:x", 0.0).unwrap().is_empty());
    assert_eq!(dataset.embed(16.0).unwrap(), 2);
    assert!(dataset.neighbours("urn:x", 1.0).is_err());
    assert_eq!(dataset.neighbours("urn:a", 2.0).unwrap().len(), 1);
    assert_eq!(dataset.replace(r#"{"urn:absent":[1]}"#).unwrap().loaded, 0);
    assert!(dataset.neighbours("urn:a", 1.0).is_err());
}

#[test]
fn reject_invalid_entries_by_name_and_keep_the_previous_set() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    dataset.replace(VECTORS).unwrap();
    for (input, name) in [
        (r#"{"urn:z":[1],"urn:z":[1]}"#, "urn:z"),
        (r#"{"urn:y":[1],"urn:\u0079":[2]}"#, "urn:y"),
        (r#"{"urn:absent":[1],"urn:absent":[2]}"#, "urn:absent"),
        (r#"{"urn:a":[1],"urn:missing":[1,2]}"#, "urn:missing"),
        (r#"{"urn:z":[1,2],"urn:a":[1]}"#, "urn:a"),
        (r#"{"urn:a":[0,-0]}"#, "urn:a"),
        (r#"{"urn:absent":[]}"#, "urn:absent"),
        (r#"{"urn:z":[1e300]}"#, "urn:z"),
        (r#"{"urn:z":[1e99999]}"#, "urn:z"),
        (r#"{"urn:z":[NaN]}"#, "urn:z"),
        (r#"{"urn:z":[null]}"#, "urn:z"),
        (r#"{"urn:z":["1"]}"#, "urn:z"),
        (r#"{"urn:z":123}"#, "urn:z"),
        (r#"{"urn:bad iri":[1]}"#, "urn:bad iri"),
        (r#"{"relative":[1]}"#, "relative"),
    ] {
        let error = dataset.replace(input).unwrap_err();
        assert!(error.contains(name), "{input}: {error}");
    }
    for input in ["{}", "[]", "false", "null", "{", r#"{"urn:x":[1]} {}"#] {
        assert!(dataset.replace(input).is_err(), "{input}");
    }
    assert_eq!(dataset.neighbours("urn:x", 1.0).unwrap()[0].iri, "urn:a");
}

#[test]
fn components_are_bounded_before_allocation() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    for dimension in [0.0, -1.0, 0.5, f64::INFINITY, f64::NAN, f64::MAX] {
        assert!(dataset.embed(dimension).is_err());
    }
    assert!(dataset
        .embed((MAX_VECTOR_COMPONENTS / 2 + 1) as f64)
        .unwrap_err()
        .contains("components"));
    let oversized = format!(
        r#"{{"urn:a":[{}1],"urn:z":[1]}}"#,
        "1,".repeat(MAX_VECTOR_COMPONENTS - 1)
    );
    let error = dataset.replace(&oversized).unwrap_err();
    assert!(
        error.contains("urn:z")
            && error.contains(&format!(
                "maximum of {MAX_VECTOR_COMPONENTS} vector components"
            )),
        "{error}"
    );
    dataset.replace(VECTORS).unwrap();
    for k in [-1.0, 0.1, f64::NAN, f64::INFINITY, f64::MAX] {
        assert!(dataset.neighbours("urn:a", k).is_err());
    }
    for iri in ["relative", "urn:absent", "urn:p"] {
        assert!(dataset.neighbours(iri, 1.0).is_err());
    }
}

#[test]
fn extreme_vectors_preserve_direction() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    dataset
        .replace(r#"{"urn:a":[1e-30,0],"urn:z":[1e30,0]}"#)
        .unwrap();
    assert_eq!(dataset.neighbours("urn:a", 1.0).unwrap()[0].score, 1.0);
}

#[test]
fn ask_and_unsupported_forms() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    dataset.replace(VECTORS).unwrap();
    for (iri, expected) in [("urn:x", true), ("urn:missing", false)] {
        let q = format!("ASK {{ ?n <http://sparq.dev/vec#nearest> (<{iri}> 1) }}");
        let result: Value = serde_json::from_str(&dataset.run(&q).unwrap()).unwrap();
        assert_eq!(result, json!({"head":{},"boolean":expected}));
    }
    for q in ["DESCRIBE <urn:a>", "CONSTRUCT WHERE { ?s ?p ?o }"] {
        assert!(dataset.run(q).unwrap_err().contains("SELECT and ASK"));
    }
    for q in [
        "bad",
        r#"SELECT ?n { ?n <http://sparq.dev/vec#nearest> ("1" 2) }"#,
        "ASK { ?n <http://sparq.dev/vec#nearest> (<urn:x> -1) }",
    ] {
        assert!(dataset.run(q).is_err());
    }
    assert!(VectorDataset::load("!", "turtle").is_err());
}

#[test]
fn labels_in_named_graphs_are_searchable_and_blank_nodes_are_omitted() {
    let mut dataset = VectorDataset::load(
        r#"
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
        <urn:g> { <urn:a> rdfs:label "Alice" . [] rdfs:label "Alias" }
        <urn:b> rdfs:label "Bob" .
    "#,
        "trig",
    )
    .unwrap();
    let plain = dataset
        .run("SELECT ?s { ?s ?p ?o FILTER(isIRI(?s)) } ORDER BY ?s")
        .unwrap();
    let rows: Value = serde_json::from_str(&plain).unwrap();
    assert_eq!(rows["results"]["bindings"][0]["s"]["value"], "urn:a");
    assert_eq!(rows["results"]["bindings"][1]["s"]["value"], "urn:b");
    assert!(dataset.neighbours("urn:b", 1.0).is_err());
    assert_eq!(dataset.embed(32.0).unwrap(), 2);
    assert_eq!(dataset.neighbours("urn:b", 3.0).unwrap()[0].iri, "urn:a");
}

#[test]
fn tied_prefix_iris_keep_the_same_order_as_k_grows() {
    for data in [
        "<urn:seed> <urn:p> <urn:a>, <urn:a!> .",
        "<urn:seed> <urn:p> <urn:a!>, <urn:a> .",
    ] {
        let mut dataset = VectorDataset::load(data, "turtle").unwrap();
        dataset
            .replace(r#"{"urn:a":[1],"urn:a!":[1],"urn:seed":[1]}"#)
            .unwrap();
        let first = dataset.neighbours("urn:seed", 1.0).unwrap();
        let both = dataset.neighbours("urn:seed", 2.0).unwrap();
        assert_eq!(first[0].iri, "urn:a!");
        assert_eq!(first[0], both[0]);
    }
}

#[test]
fn label_limit_counts_all_distinct_subjects_and_offers_alternatives() {
    let data = format!(r#"{DATA} <urn:a> rdfs:label "Another" . <urn:b> rdfs:label "Beta" ."#);
    let mut dataset = VectorDataset::load(&data, "turtle").unwrap();
    let dimension = MAX_VECTOR_COMPONENTS / 2 + 1;
    let error = dataset.embed(dimension as f64).unwrap_err();
    for detail in [
        "3 labels",
        "1 label fits",
        &dimension.to_string(),
        "predicate",
        "file",
    ] {
        assert!(error.contains(detail), "{error}");
    }
}

#[test]
fn tiny_json_vectors_keep_their_nearest_match() {
    let mut dataset = VectorDataset::load(DATA, "turtle").unwrap();
    for seed in ["1e-45,2e-45", "1e-80,2e-80"] {
        let input = format!(r#"{{"urn:x":[{seed}],"urn:a":[1,1],"urn:z":[1,2]}}"#);
        dataset.replace(&input).unwrap();
        let best = &dataset.neighbours("urn:x", 1.0).unwrap()[0];
        assert_eq!(best.iri, "urn:z");
        assert!((best.score - 1.0).abs() < 1e-6);
    }
}

#[test]
fn blank_labels_alone_leave_an_empty_search() {
    let mut data = VectorDataset::load(
        r#"_:b <http://www.w3.org/2000/01/rdf-schema#label> "Alpha" ."#,
        "turtle",
    )
    .unwrap();
    assert_eq!(data.embed(2.0).unwrap(), 0);
    assert_eq!(
        data.run(r#"ASK { ?s <http://sparq.dev/vec#nearest> ("1,0" 1) }"#)
            .unwrap(),
        r#"{"head":{},"boolean":false}"#
    );
}

#[test]
fn vector_input_describes_the_expected_mapping() {
    let mut data = VectorDataset::load(DATA, "turtle").unwrap();
    let error = data.replace("[1,2]").unwrap_err();
    assert!(error.contains("object mapping IRIs"), "{error}");
}

#[test]
fn label_embeddings_can_fill_the_component_limit() {
    let mut data = VectorDataset::load(DATA, "turtle").unwrap();
    assert_eq!(data.embed(2_097_152.0).unwrap(), 2);
}
