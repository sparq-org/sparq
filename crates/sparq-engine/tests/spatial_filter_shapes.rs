//! Which spatial FILTERs the engine asks the installed index about, and with what
//! question. The index here only writes the questions down and declines each of them,
//! so an answer never depends on it.

use std::sync::{Arc, Mutex};

use oxrdf::{Literal, Term};
use sparq_core::Graph;
use sparq_engine::{
    query, with_functions, with_spatial_index, FunctionRegistry, SpatialProvider, SpatialQuery,
};

const GEOF: &str = "http://www.opengis.net/def/function/geosparql/";
const METRE: &str = "http://www.opengis.net/def/uom/OGC/1.0/metre";
const KM: &str = "http://example.org/km";

#[derive(Clone, Debug, PartialEq)]
enum Question {
    Distance {
        point: String,
        radius: f64,
        unit: String,
        inclusive: bool,
    },
    Box(String),
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Question>>);

impl SpatialProvider for Recorder {
    fn candidates(&self, query: &SpatialQuery) -> Option<Vec<Term>> {
        self.0.lock().unwrap().push(match query {
            SpatialQuery::DistanceWithin {
                point_wkt,
                radius,
                unit_iri,
                inclusive,
            } => Question::Distance {
                point: point_wkt.to_string(),
                radius: *radius,
                unit: unit_iri.to_string(),
                inclusive: *inclusive,
            },
            SpatialQuery::BboxIntersects { arg_wkt } => Question::Box(arg_wkt.to_string()),
        });
        None
    }

    fn is_indexed(&self, _: &Term) -> bool {
        true
    }
}

/// The question that the index gets for a FILTER, if any.
fn asked(filter: &str) -> Option<Question> {
    let data =
        r#"<urn:a> <urn:geom> "POINT(1 1)"^^<http://www.opengis.net/ont/geosparql#wktLiteral> ."#;
    let graph = Graph::load_str(data, "ntriples").unwrap();
    let mut functions = FunctionRegistry::new();
    for name in ["distance", "area"] {
        functions.register(format!("{GEOF}{name}"), |_: &[Term]| {
            Ok(Literal::from(3.0).into())
        });
    }
    for name in [
        "sfIntersects",
        "sfWithin",
        "sfDisjoint",
        "ehDisjoint",
        "rcc8dc",
    ] {
        functions.register(format!("{GEOF}{name}"), |_: &[Term]| {
            Ok(Literal::from(true).into())
        });
    }
    let text = format!(
        "PREFIX geof: <{GEOF}> PREFIX geo: <http://www.opengis.net/ont/geosparql#>
         PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
         SELECT ?g {{ ?s <urn:geom> ?g FILTER({filter}) }}"
    );
    with_functions(&functions, || {
        let alone = query(&graph, &text).unwrap_or_else(|e| panic!("{filter}: {e}"));
        let index = Arc::new(Recorder::default());
        let answer = with_spatial_index(index.clone(), || query(&graph, &text)).unwrap();
        assert_eq!(answer.rows, alone.rows, "{filter}");
        let mut questions = std::mem::take(&mut *index.0.lock().unwrap());
        assert!(questions.len() <= 1, "{filter}: {questions:?}");
        questions.pop()
    })
}

const POINT: &str = r#""POINT(0 0)"^^geo:wktLiteral"#;

fn distance(radius: f64, unit: &str, inclusive: bool) -> Option<Question> {
    Some(Question::Distance {
        point: "POINT(0 0)".into(),
        radius,
        unit: unit.into(),
        inclusive,
    })
}

#[test]
fn an_upper_bound_of_a_distance_becomes_a_window() {
    let near = format!("geof:distance(?g, {POINT}, <{METRE}>)");
    assert_eq!(asked(&format!("{near} < 5")), distance(5.0, METRE, false));
    assert_eq!(asked(&format!("{near} <= 5.5")), distance(5.5, METRE, true));
    assert_eq!(asked(&format!("5 > {near}")), distance(5.0, METRE, false));
    assert_eq!(asked(&format!("5e0 >= {near}")), distance(5.0, METRE, true));
    assert_eq!(asked(&format!("{near} <= 0")), distance(0.0, METRE, true));

    // The point can come first, the unit can be another one or missing.
    let km = format!("geof:distance({POINT}, ?g, <{KM}>)");
    assert_eq!(asked(&format!("{km} < 2")), distance(2.0, KM, false));
    let plain = format!("geof:distance(?g, {POINT})");
    assert_eq!(asked(&format!("{plain} < 2")), distance(2.0, METRE, false));
}

#[test]
fn a_distance_without_a_finite_window_stays_with_the_filter() {
    let near = format!("geof:distance(?g, {POINT}, <{METRE}>)");
    for filter in [
        // Lower bounds, equality, and no comparison at all.
        format!("{near} > 1"),
        format!("{near} >= 1"),
        format!("5 < {near}"),
        format!("5 <= {near}"),
        format!("{near} = 3"),
        near.clone(),
        // No useful radius.
        format!("{near} < -1"),
        format!(r#"{near} < "INF"^^xsd:double"#),
        format!(r#"{near} < "NaN"^^xsd:double"#),
        format!(r#"{near} < "five""#),
        format!("{near} < ?g"),
        // Another function, or other arguments.
        format!("geof:area(?g, {POINT}, <{METRE}>) < 5"),
        format!("geof:distance(?g, {POINT}, \"{METRE}\") < 5"),
        format!("geof:distance(?g, {POINT}, <{METRE}>, 1) < 5"),
        "geof:distance(?g) < 5".to_owned(),
        format!("geof:distance(?g, ?g, <{METRE}>) < 5"),
        format!("geof:distance({POINT}, {POINT}, <{METRE}>) < 5"),
        // A string is not a geometry.
        format!("geof:distance(?g, \"POINT(0 0)\", <{METRE}>) < 5"),
    ] {
        assert_eq!(asked(&filter), None, "{filter}");
    }
}

#[test]
fn a_relation_with_a_common_point_becomes_a_box() {
    let point = || Some(Question::Box("POINT(0 0)".into()));
    assert_eq!(asked(&format!("geof:sfIntersects(?g, {POINT})")), point());
    assert_eq!(asked(&format!("geof:sfWithin({POINT}, ?g)")), point());
    for filter in [
        format!("geof:sfDisjoint(?g, {POINT})"),
        format!("geof:ehDisjoint(?g, {POINT})"),
        format!("geof:rcc8dc({POINT}, ?g)"),
        format!("geof:sfIntersects(?g, {POINT}, {POINT})"),
        "geof:sfIntersects(?g, \"POINT(0 0)\")".to_owned(),
        "geof:sfIntersects(?g, ?s)".to_owned(),
        format!("!geof:sfIntersects(?g, {POINT})"),
    ] {
        assert_eq!(asked(&filter), None, "{filter}");
    }
}
