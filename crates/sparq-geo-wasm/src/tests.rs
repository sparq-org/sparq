use super::*;
use geo::Point;
use serde_json::{json, Value};
use sparq_engine::{json::to_sparql_json, query_prepared, query_with_functions};
use sparq_geo::GeoIndex;

fn fixture() -> Value {
    serde_json::from_str(include_str!("../tests/fixtures/surface-geosparql.json")).unwrap()
}

#[test]
fn site_queries_match_direct_calls_and_captured_terms() {
    let sample = fixture();
    for query in sample["queries"].as_array().unwrap() {
        let rewrite = query["rewrite"].as_bool().unwrap_or(false);
        let data = sample[if rewrite { "features" } else { "cities" }]
            .as_str()
            .unwrap();
        let sparql = query["sparql"].as_str().unwrap();
        let graph = Graph::load_str(data, "turtle").unwrap();
        let direct = if rewrite {
            let prepared = geosparql_rewrite(sparql).unwrap();
            with_functions(&geof_registry(), || query_prepared(&graph, &prepared)).unwrap()
        } else {
            query_with_functions(&graph, sparql, &geof_registry()).unwrap()
        };
        let dataset = GeoDataset::load(data, "turtle").unwrap();
        let answer = dataset.run(sparql, rewrite).unwrap();
        let result: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(
            result,
            serde_json::from_str::<Value>(&to_sparql_json(&direct)).unwrap()
        );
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
        if rewrite {
            let plain: Value = serde_json::from_str(&dataset.run(sparql, false).unwrap()).unwrap();
            assert_eq!(plain["results"]["bindings"], json!([]));
        }
    }
}

#[test]
fn captured_index_uses_the_same_features() {
    let sample = fixture();
    let graph = Graph::load_str(sample["features"].as_str().unwrap(), "turtle").unwrap();
    let index = GeoIndex::build(&graph);
    assert_eq!(
        sample["build"],
        json!({"len":index.len(), "skipped":index.skipped()})
    );
    let center = Point::new(
        sample["center"]["lon"].as_f64().unwrap(),
        sample["center"]["lat"].as_f64().unwrap(),
    );
    for (i, hits) in [
        index.nearest(center, 4),
        index.within_distance(center, 5000.0, None),
    ]
    .iter()
    .enumerate()
    {
        let expected = sample["index"][i]["hits"].as_array().unwrap();
        assert_eq!(hits.len(), expected.len());
        for ((term, metres), hit) in hits.iter().zip(expected) {
            assert_eq!(term.to_string(), hit["term"]);
            assert!((metres - hit["metres"].as_f64().unwrap()).abs() < 1e-8);
        }
    }
    let hits = index
        .intersects_wkt("POLYGON((1 48, 3 48, 3 49.5, 1 49.5, 1 48))")
        .unwrap();
    assert_eq!(
        sample["index"][2]["hits"],
        json!(hits
            .iter()
            .map(|t| json!({"term": t.to_string(), "metres": null}))
            .collect::<Vec<_>>())
    );
}

#[test]
fn dataset_scopes_ask_and_accessors() {
    let dataset = GeoDataset::load(r#"<urn:x> <urn:loc> "POINT(0 1)"^^<http://www.opengis.net/ont/geosparql#wktLiteral> <urn:g> ."#, "nquads").unwrap();
    let ask = "ASK { GRAPH <urn:g> { ?s <urn:loc> ?pt FILTER(<http://www.opengis.net/def/function/geosparql/dimension>(?pt) = 0) } }";
    for rewrite in [false, true] {
        assert_eq!(
            dataset.run(ask, rewrite).unwrap(),
            r#"{"head":{},"boolean":true}"#
        );
        assert_eq!(
            dataset.run("ASK { ?s ?p ?o }", rewrite).unwrap(),
            r#"{"head":{},"boolean":false}"#
        );
        for query in ["DESCRIBE <urn:x>", "CONSTRUCT WHERE { ?s ?p ?o }"] {
            assert!(dataset
                .run(query, rewrite)
                .unwrap_err()
                .contains("SELECT and ASK"));
        }
        assert!(dataset.run("SELECT bad", rewrite).is_err());
    }
    assert!(GeoDataset::load("!", "turtle").is_err());
    assert!(GeoDataset::load("", "bogus").is_err());
}
