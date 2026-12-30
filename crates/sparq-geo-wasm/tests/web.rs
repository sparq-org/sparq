//! Exercise the JS boundary in a real wasm runtime.
#![cfg(target_arch = "wasm32")]

use serde_json::{json, Value};
use sparq_geo::vocab::{GML_LITERAL, WKT_LITERAL};
use sparq_geo_wasm::GeoDataset;
use wasm_bindgen_test::*;

#[wasm_bindgen_test]
fn query_rewrite_and_geometry() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/surface-geosparql.json")).unwrap();
    let data = GeoDataset::new(fixture["features"].as_str().unwrap(), "turtle")
        .ok()
        .unwrap();
    let ask = "ASK { <http://example.org/london> <http://www.opengis.net/ont/geosparql#sfWithin> <http://example.org/region> }";
    for rewrite in [true, false] {
        let result: Value = serde_json::from_str(&data.query(ask, rewrite).ok().unwrap()).unwrap();
        assert_eq!(result["boolean"], rewrite);
    }
    let shape = data.shape("LINESTRING(1 2,3 4)", WKT_LITERAL).unwrap();
    let output: String = js_sys::JSON::stringify(&shape).unwrap().into();
    let line: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(
        line,
        json!({"type":"LineString", "coordinates":[[1,2],[3,4]]})
    );
}

#[wasm_bindgen_test]
fn bad_inputs_leave_the_dataset_usable() {
    assert!(GeoDataset::new("!", "ntriples").is_err());
    let data = GeoDataset::new("<urn:g> { <urn:a> <urn:p> 1 }", "trig")
        .ok()
        .unwrap();
    for text in ["POINT EMPTY", "<urn:bad> POINT(1 2)", "POINT(1 NaN)", "bad"] {
        assert!(data.shape(text, WKT_LITERAL).is_err());
    }
    let nested = format!(
        "{}POINT(1 2){}",
        "GEOMETRYCOLLECTION(".repeat(500),
        ")".repeat(500)
    );
    assert!(data.shape(&nested, WKT_LITERAL).is_err());
    assert!(data.shape("POINT(1 2) trailing", WKT_LITERAL).is_err());
    assert!(data
        .shape(
            "<Point><pos>1 2</pos><posList>3 4</posList></Point>",
            GML_LITERAL
        )
        .is_err());
    assert!(data
        .shape(
            r#"<Point><pos srsName="urn:bad">1 2</pos></Point>"#,
            GML_LITERAL
        )
        .is_err());
    let line = format!("LINESTRING({}0 1)", "0 0,".repeat(10_000));
    assert!(format!("{:?}", data.shape(&line, WKT_LITERAL).unwrap_err()).contains("10000 points"));
    assert!(data.query("DESCRIBE <urn:a>", false).is_err());
    assert!(data.query("bad", true).is_err());
    let json = data
        .query("SELECT ?s WHERE { GRAPH <urn:g> { ?s ?p ?o } }", false)
        .ok()
        .unwrap();
    assert!(json.contains("urn:a"));
}

#[wasm_bindgen_test]
fn browser_location_examples_match_the_native_index() {
    let sample: Value =
        serde_json::from_str(include_str!("fixtures/surface-geosparql.json")).unwrap();
    let data = GeoDataset::new(sample["features"].as_str().unwrap(), "turtle")
        .ok()
        .unwrap();
    for (i, query) in sample["indexQueries"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let output = data.query(query.as_str().unwrap(), false).ok().unwrap();
        let result: Value = serde_json::from_str(&output).unwrap();
        let hits: Vec<_> = result["results"]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let iri = row["feature"]["value"].as_str().unwrap();
                let metres = row["metres"]["value"]
                    .as_str()
                    .map(|s| serde_json::from_str::<serde_json::Number>(s).unwrap());
                json!({"term":format!("<{iri}>"), "metres":metres})
            })
            .collect();
        assert_eq!(sample["index"][i]["hits"], json!(hits));
    }
}

#[wasm_bindgen_test]
fn an_overlay_over_the_limit_is_refused() {
    // Tall, narrow teeth that all fall in one column of the work estimate.
    let teeth = 25_500;
    let mut ring = String::from("0 -1");
    for i in 0..teeth {
        let (a, b) = (
            (f64::from(i) + 0.25) / f64::from(teeth),
            (f64::from(i) + 0.75) / f64::from(teeth),
        );
        ring.push_str(&format!(",{a} 0,{a} 0.0002,{b} 0.0002,{b} 0"));
    }
    let data = GeoDataset::new(
        &format!("<urn:a> <urn:wkt> \"POLYGON(({ring},400 0,400 -1,0 -1))\"^^<{WKT_LITERAL}> ."),
        "turtle",
    )
    .ok()
    .unwrap();
    let query = format!(
        "PREFIX geof: <http://www.opengis.net/def/function/geosparql/> \
         SELECT ?u {{ ?s ?p ?g BIND(geof:union(?g, \"POLYGON((500 0,501 0,500 1,500 0))\"^^<{WKT_LITERAL}>) AS ?u) }}"
    );
    let result: Value = serde_json::from_str(&data.query(&query, false).ok().unwrap()).unwrap();
    assert_eq!(result["results"]["bindings"], json!([{}]));
}
