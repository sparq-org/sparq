//! The server's default features include the engine's `date-arithmetic`.

#[test]
fn a_query_can_subtract_dates() {
    let graph = sparq_core::Graph::load_str("", "ntriples").unwrap();
    let query = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> \
                 SELECT (\"2024-03-01\"^^xsd:date - \"2024-02-28\"^^xsd:date AS ?d) {}";
    let result = sparq_engine::query(&graph, query).unwrap();
    let days = result.rows[0][0].as_ref().map(ToString::to_string);
    let expected = "\"P2D\"^^<http://www.w3.org/2001/XMLSchema#dayTimeDuration>";
    assert_eq!(days.as_deref(), cfg!(feature = "date-arithmetic").then_some(expected));
}
