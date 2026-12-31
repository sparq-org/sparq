use super::*;
use sparq_fedclient::discovery::{discover, MapFetcher};
use sparq_fedplan::select_sources;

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

/// The steps, the first of which asks sources.
fn steps(query: &str, sources: Value) -> Vec<Value> {
    run(query, sources)["steps"].as_array().unwrap().clone()
}

#[test]
fn selection_join_and_request_equal_the_rust_apis() {
    let other = "https://example.org/other";
    let sources = json!([
        {"url": URL, "interface": "sparql", "serviceDescription": SD, "void": VOID},
        {"url": other, "interface": "sparql", "serviceDescription": SD, "void": VOID.replace('7', "9")},
    ]);
    let result = &steps(QUERY, sources)[0];
    let read = |url: &str, void: String| {
        let map = MapFetcher::new()
            .with(url, SD)
            .with("https://example.org/.well-known/void", void);
        discover(url, &map).unwrap().descriptor.unwrap()
    };
    let descriptors = [read(URL, VOID.into()), read(other, VOID.replace('7', "9"))];
    let select = Select::parse(QUERY).unwrap();
    let selection = select_sources(&select.bgp, &descriptors);
    let options = PlanOptions::default();
    let tree = plan_bgp(&select.bgp, &selection, &descriptors, &options).unwrap();
    let kept = &result["selection"][0]["kept"];
    assert_eq!(kept[0]["estimatedRows"], 7.0);
    assert_eq!(kept[1]["estimatedRows"], 9.0);
    assert_eq!(result["plan"]["joinOrder"], json!(tree.join_order()));
    assert_eq!(result["plan"]["estimatedCost"], tree.total_cost);
    assert_eq!(
        result["plan"]["root"]["estimatedRows"],
        tree.root.cardinality()
    );
    let capabilities = [Capability::endpoint(), Capability::endpoint()];
    let requests = select.requests(&selection, &capabilities).unwrap();
    assert_eq!(result["requests"].as_array().unwrap().len(), requests.len());
    for (got, want) in result["requests"].as_array().unwrap().iter().zip(&requests) {
        assert_eq!(got["source"], want.group.source);
        assert_eq!(got["query"], want.pushed.sub.sparql);
        assert_eq!(got["pushedFilters"], json!(want.pushed.pushed_filters));
        assert_eq!(got["localFilters"], json!(want.pushed.local_filters));
    }
}

#[test]
fn one_source_gets_everything_and_local_filters_keep_join_keys() {
    let old = SD.replace("SPARQL11Query", "SPARQL10Query");
    for source in [
        json!({"url": URL, "interface": "sparql"}),
        json!({"url": URL, "interface": "sparql", "serviceDescription": old}),
    ] {
        let all = steps(QUERY, json!([source]));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0]["plan"], Value::Null);
        let q = all[0]["requests"][0]["query"].as_str().unwrap();
        assert!(q.contains("FILTER") && q.contains("ORDER BY") && q.contains("LIMIT"));
    }
    let absent = steps(
        "SELECT * { ?s <urn:absent> ?o }",
        json!([{
            "url": URL, "interface": "sparql", "void": VOID,
        }]),
    );
    assert_eq!(absent[0]["selection"][0]["kept"], json!([]));
    assert_eq!(absent[0]["selection"][0]["pruned"], json!([0]));
    assert_eq!(absent[0]["requests"], json!([]));
    let all = steps(
        "SELECT ?x WHERE { ?s <urn:p> ?x . ?s <urn:q> ?y FILTER(?x > 1 && ?x < ?y) } LIMIT 4",
        json!([
            {"url": URL, "interface":"sparql", "void":"@prefix v: <http://rdfs.org/ns/void#> . [] v:property <urn:p> .", "serviceDescription":SD},
            {"url":"https://example.org/other", "interface":"tpf", "void":"[] <http://rdfs.org/ns/void#property> <urn:q> ."},
        ]),
    );
    let result = &all[0];
    assert_eq!(result["selection"][0]["pruned"], json!([1]));
    assert_eq!(result["selection"][1]["pruned"], json!([0]));
    let left = &result["requests"][0];
    assert_eq!(left["pushedFilters"], json!([0]));
    assert_eq!(left["localFilters"], json!([1]));
    let q = left["query"].as_str().unwrap();
    assert!(q.starts_with("SELECT ?s ?x WHERE"));
    assert!(!q.contains("LIMIT"));
    assert_eq!(result["requests"][1]["localFilters"], json!([0, 1]));
    assert!(all[1]["local"].to_string().contains("LIMIT 4"));
}

#[test]
fn later_steps_get_the_values_of_earlier_ones() {
    let sources = json!([
        {"url": URL, "interface": "sparql", "serviceDescription": SD, "void": VOID},
        {"url": "https://example.org/other", "interface": "sparql", "serviceDescription": SD,
         "void": VOID.replace("urn:q", "urn:r")},
    ]);
    let query = "SELECT * { ?s <urn:p> ?x OPTIONAL { ?s <urn:r> ?y } }";
    let all = steps(query, sources.clone());
    assert_eq!(all.len(), 3);
    assert_eq!(all[0]["requests"].as_array().unwrap().len(), 2);
    assert_eq!(all[1]["values"], json!(["s"]));
    let requests = all[1]["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["source"], 1);
    assert!(requests[0]["query"].as_str().unwrap().contains("VALUES ?s { … }"));
    let read = json!({"operator": "OPTIONAL", "parts": [{"step": 0}, {"step": 1}]});
    assert_eq!(all[2]["local"]["parts"], json!([read]));
    let path = steps("ASK { <urn:a> <urn:p>+ ?x }", sources);
    assert_eq!(path[0]["repeated"], true);
    assert!(path[1]["local"]["operator"].as_str().unwrap().starts_with("Follow the path"));
}

#[test]
fn fragments_stay_separate_and_missing_statistics_never_prune() {
    for (interface, block) in [("brtpf", 12), ("tpf", 0)] {
        let result = run(
            QUERY,
            json!([{"url":URL, "interface":interface, "maxBindings":12}]),
        );
        assert_eq!(result["sources"][0]["bindBlockSize"], block);
        let requests = result["steps"][0]["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 2);
        for (i, request) in requests.iter().enumerate() {
            assert_eq!(request["fragment"], true);
            assert_eq!(request["patterns"], json!([i]));
            assert!(!request["query"].as_str().unwrap().contains("FILTER"));
            assert_eq!(request["localFilters"], json!([0]));
        }
    }
    let result = &steps(
        "SELECT * WHERE { ?s <urn:p> ?o }",
        json!([
            {"url": URL, "interface":"sparql"},
            {"url":"https://example.org/tpf", "interface":"tpf", "void":"<urn:d> <http://rdfs.org/ns/void#triples> 40 ."},
        ]),
    )[0];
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
    let source = json!([{"url":URL, "interface":"sparql"}]);
    for (query, problem) in [
        (format!("ASK {{ FILTER(1{}) }}", " - 1".repeat(200)), "nested"),
        (format!("ASK {{ {} }}", "OPTIONAL { } ".repeat(200)), "nested"),
        ("INSERT DATA { <urn:a> <urn:b> <urn:c> }".into(), "SPARQL Update"),
        ("SELECT * { SERVICE <urn:x> { ?s ?p ?o } }".into(), "no member"),
        ("SELECT".into(), "Invalid SPARQL"),
    ] {
        let error = plan(&request(&query, source.clone())).unwrap_err();
        assert!(error.contains(problem), "{error}");
    }
}

#[test]
fn class_only_source_is_kept_once() {
    let result = &steps(
        "SELECT * { ?s a <urn:D> }",
        json!([{"url": URL, "interface":"sparql", "void":"[] <http://rdfs.org/ns/void#class> <urn:D> ."}]),
    )[0];
    assert_eq!(result["selection"][0]["kept"].as_array().unwrap().len(), 1);
    assert_eq!(result["requests"].as_array().unwrap().len(), 1);
}

#[test]
fn missing_statistics_affect_only_dependent_estimates() {
    let result = &steps(
        QUERY,
        json!([
            {"url":URL, "interface":"sparql", "void":"@prefix v: <http://rdfs.org/ns/void#> . [] v:property <urn:p> ; v:triples 1 ."},
            {"url":"https://example.org/tpf", "interface":"tpf", "void":"[] <http://rdfs.org/ns/void#property> <urn:q> ."}
        ]),
    )[0];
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
    let no_void = &steps(QUERY, json!([{"url":URL, "interface":"tpf"}]))[0];
    assert!(no_void["selection"][0]["kept"][0]["estimatedRows"].is_null());
    assert!(no_void["plan"]["root"]["estimatedRows"].is_null());
}
