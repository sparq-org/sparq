use super::*;
use sparq_fedclient::{
    discovery::{discover, MapFetcher},
    exclusive_groups, push_group, Capability, Filter, FilterClass, OrderKey,
};
use sparq_fedplan::{select_sources, Bgp, Term, TriplePattern, Var};

const SD: &str = r#"<urn:s> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/ns/sparql-service-description#Service> .
<urn:s> <http://www.w3.org/ns/sparql-service-description#supportedLanguage> <http://www.w3.org/ns/sparql-service-description#SPARQL11Query> ."#;
const VOID: &str = r#"_:a <http://rdfs.org/ns/void#property> <urn:p> .
_:a <http://rdfs.org/ns/void#triples> "7" .
_:b <http://rdfs.org/ns/void#property> <urn:q> .
_:b <http://rdfs.org/ns/void#triples> "3" ."#;
const URL: &str = "https://example.org/query";
const QUERY: &str =
    "SELECT ?s WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER(BOUND(?x)) } ORDER BY DESC(?s) LIMIT 5";

fn request(query: &str, sources: Value) -> String {
    json!({"sources": sources, "query": query}).to_string()
}

fn run(query: &str, sources: Value) -> Value {
    serde_json::from_str(&plan(&request(query, sources)).unwrap()).unwrap()
}

#[test]
fn selection_join_and_request_equal_the_rust_apis() {
    let result = run(
        QUERY,
        json!([{
            "url": URL, "interface": "sparql", "serviceDescription": SD, "void": VOID,
        }]),
    );
    let map = MapFetcher::new()
        .with(URL, SD)
        .with("https://example.org/.well-known/void", VOID);
    let direct = discover(URL, &map).unwrap();
    let descriptors = [direct.descriptor.unwrap()];
    let pattern = |pred: &str, obj: &str| {
        TriplePattern::new(
            Term::Var(Var::new("s")),
            Term::Iri(pred.into()),
            Term::Var(Var::new(obj)),
        )
    };
    let bgp = Bgp::new(vec![pattern("urn:p", "x"), pattern("urn:q", "y")]);
    let selection = select_sources(&bgp, &descriptors);
    let tree = plan_bgp(&bgp, &selection, &descriptors, &PlanOptions::default()).unwrap();
    let group = &exclusive_groups(&selection, &bgp)[0];
    let filter = Filter::new(vec!["x".into()], "BOUND(?x)", FilterClass::Full);
    let direct = push_group(
        group,
        &bgp,
        &Capability::endpoint(),
        &["s".into()],
        &[filter],
        &[OrderKey::desc("s")],
        Some(5),
    )
    .unwrap();
    assert_eq!(
        result["selection"][0]["kept"][0]["estimatedRows"],
        selection[0].total_cardinality()
    );
    assert_eq!(result["plan"]["joinOrder"], json!(tree.join_order()));
    assert_eq!(result["plan"]["estimatedCost"], tree.total_cost);
    assert_eq!(
        result["plan"]["root"]["estimatedRows"],
        tree.root.cardinality()
    );
    assert_eq!(result["requests"][0]["query"], direct.sub.sparql);
    assert_eq!(result["requests"][0]["pushedFilters"], json!([0]));
    assert_eq!(result["requests"][0]["localFilters"], json!([]));
}

#[test]
fn service_description_changes_order_and_limit_and_local_filters_keep_join_keys() {
    let declared = json!([{"url": URL, "interface": "sparql"}]);
    let plain = run(QUERY, declared);
    let q = plain["requests"][0]["query"].as_str().unwrap();
    assert!(!q.contains("ORDER BY") && !q.contains("LIMIT"));
    let old = SD.replace("SPARQL11Query", "SPARQL10Query");
    let result = run(
        QUERY,
        json!([{"url": URL, "interface":"sparql", "serviceDescription":old}]),
    );
    let q = result["requests"][0]["query"].as_str().unwrap();
    assert!(!q.contains("ORDER BY") && !q.contains("LIMIT"));
    let absent = run(
        "SELECT * { ?s <urn:absent> ?o }",
        json!([{
            "url": URL, "interface": "sparql", "void": VOID,
        }]),
    );
    assert_eq!(absent["selection"][0]["kept"], json!([]));
    assert_eq!(absent["selection"][0]["pruned"], json!([0]));
    assert_eq!(absent["requests"], json!([]));
    let result = run(
        "SELECT ?x WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER(?x > 1 && ?x < ?y) } LIMIT 4",
        json!([
            {"url": URL, "interface":"sparql", "void":"@prefix v: <http://rdfs.org/ns/void#> . [] v:property <urn:p> .", "serviceDescription":SD},
            {"url":"https://example.org/other", "interface":"tpf", "void":"[] <http://rdfs.org/ns/void#property> <urn:q> ."},
        ]),
    );
    assert_eq!(result["selection"][0]["pruned"], json!([1]));
    assert_eq!(result["selection"][1]["pruned"], json!([0]));
    let left = &result["requests"][0];
    assert_eq!(left["pushedFilters"], json!([0]));
    assert_eq!(left["localFilters"], json!([1]));
    let q = left["query"].as_str().unwrap();
    assert!(q.starts_with("SELECT ?s ?x WHERE"));
    assert!(!q.contains("LIMIT"));
    assert_eq!(result["requests"][1]["localFilters"], json!([0, 1]));
}

#[test]
fn fragments_stay_separate_and_missing_statistics_never_prune() {
    for (interface, block) in [("brtpf", 12), ("tpf", 0)] {
        let result = run(
            QUERY,
            json!([{"url":URL, "interface":interface, "maxBindings":12}]),
        );
        assert_eq!(result["sources"][0]["bindBlockSize"], block);
        let requests = result["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 2);
        for (i, request) in requests.iter().enumerate() {
            assert_eq!(request["fragment"], true);
            assert_eq!(request["patterns"], json!([i]));
            assert!(!request["query"].as_str().unwrap().contains("FILTER"));
            assert_eq!(request["localFilters"], json!([0]));
        }
    }
    let result = run(
        "SELECT * WHERE { ?s <urn:p> ?o }",
        json!([
            {"url": URL, "interface":"sparql"},
            {"url":"https://example.org/tpf", "interface":"tpf", "void":"<urn:d> <http://rdfs.org/ns/void#triples> 40 ."},
        ]),
    );
    assert_eq!(result["selection"][0]["kept"].as_array().unwrap().len(), 2);
    assert_eq!(result["selection"][0]["pruned"], json!([]));
    assert_eq!(result["requests"][0]["exclusive"], false);
    assert_eq!(result["requests"][1]["fragment"], true);
}

#[test]
fn invalid_or_oversized_requests_are_rejected() {
    for input in [
        "{}".into(),
        "[".repeat(5000),
        " ".repeat(524_289),
        request(QUERY, json!([])),
        request(QUERY, json!([{"url":"bad", "interface":"sparql"}])),
        request(QUERY, json!([{"url":URL, "interface":"bad"}])),
        request(
            QUERY,
            json!([{"url":URL, "interface":"brtpf", "maxBindings":0}]),
        ),
        request(
            QUERY,
            json!([{"url":URL, "interface":"sparql", "void":"not RDF"}]),
        ),
        request(
            QUERY,
            json!([{"url":URL, "interface":"sparql", "serviceDescription":"not RDF"}]),
        ),
        request(
            QUERY,
            json!([{"url":URL, "interface":"sparql", "void":"a".repeat(131_073)}]),
        ),
        request(
            &" ".repeat(16_385),
            json!([{"url":URL, "interface":"sparql"}]),
        ),
        request(
            QUERY,
            json!(vec![json!({"url":URL, "interface":"sparql"}); 33]),
        ),
    ] {
        assert!(plan(&input).is_err());
    }
    let no_service = request(
        QUERY,
        json!([{
            "url":URL, "interface":"sparql", "serviceDescription":"<urn:s> <urn:p> <urn:o> .",
        }]),
    );
    assert!(plan(&no_service).unwrap_err().contains("sd:Service"));
    let blank = request(
        QUERY,
        json!([{
            "url":URL, "interface":"sparql", "void":" ".repeat(131_073),
        }]),
    );
    assert!(plan(&blank).unwrap_err().contains("VoID"));
    let wide = format!("SELECT * WHERE {{ {} }}", "?s ?p ?o . ".repeat(33));
    let input = request(&wide, json!([{"url":URL, "interface":"tpf"}]));
    assert!(plan(&input).unwrap_err().contains("32 patterns"));
}

#[test]
fn class_only_source_is_kept_once() {
    let result = run(
        "SELECT * { ?s a <urn:D> }",
        json!([{"url": URL, "interface":"sparql", "void":"[] <http://rdfs.org/ns/void#class> <urn:D> ."}]),
    );
    assert_eq!(result["selection"][0]["kept"].as_array().unwrap().len(), 1);
    assert_eq!(result["requests"].as_array().unwrap().len(), 1);
}

#[test]
fn missing_statistics_affect_only_dependent_estimates() {
    let result = run(
        QUERY,
        json!([
            {"url":URL, "interface":"sparql", "void":"@prefix v: <http://rdfs.org/ns/void#> . [] v:property <urn:p> ; v:triples 1 ."},
            {"url":"https://example.org/tpf", "interface":"tpf", "void":"[] <http://rdfs.org/ns/void#property> <urn:q> ."}
        ]),
    );
    let rows = |i: usize| &result["selection"][i]["kept"][0]["estimatedRows"];
    assert_eq!(rows(0), 1.0);
    assert!(rows(1).is_null());
    let plan = &result["plan"];
    let root = &plan["root"];
    assert!(plan["estimatedCost"].is_null());
    assert!(root["estimatedCost"].is_null() && root["estimatedRows"].is_null());
    for node in [&root["left"], &root["right"]] {
        assert_eq!(
            node["estimatedRows"],
            *rows(node["pattern"].as_u64().unwrap() as usize)
        );
    }
    let no_void = run(QUERY, json!([{"url":URL, "interface":"sparql"}]));
    assert!(no_void["selection"][0]["kept"][0]["estimatedRows"].is_null());
    assert!(no_void["plan"]["root"]["estimatedRows"].is_null());
}
