//! The spatial aggregates, as plain functions and in SPARQL queries.
#![cfg(feature = "geof_aggregates")]

use geo::{Area, Relate};
use rand::prelude::*;
use rand::rngs::StdRng;
use sparq_core::Graph;
use sparq_geo::aggregates::{agg_bounding_box, agg_convex_hull, agg_union};
use sparq_geo::{geof, geof_aggregate_registry, geof_registry, parse_wkt_literal};
use sparq_geo::{GeoError, GeoGeometry};

type Aggregate = fn(&[GeoGeometry]) -> Result<Option<GeoGeometry>, GeoError>;

fn all(wkts: &[&str]) -> Vec<GeoGeometry> {
    wkts.iter().map(|w| parse_wkt_literal(w).unwrap()).collect()
}

fn wkt(f: Aggregate, wkts: &[&str]) -> String {
    f(&all(wkts)).unwrap().unwrap().to_wkt_literal()
}

fn same(a: &str, b: &str) -> bool {
    let [a, b] = [a, b].map(|w| parse_wkt_literal(w).unwrap().geometry);
    a.relate(&b).is_equal_topo()
}

fn square(x: f64, y: f64, side: f64) -> GeoGeometry {
    let (r, t) = (x + side, y + side);
    parse_wkt_literal(&format!(
        "POLYGON(({x} {y}, {r} {y}, {r} {t}, {x} {t}, {x} {y}))"
    ))
    .unwrap()
}

#[test]
fn bounding_box_and_hull_surround_all_members() {
    let members = [
        "POINT(4 1)",
        "LINESTRING(0 0, 2 3)",
        "POINT EMPTY",
        "POINT(2 1)",
    ];
    let rect = wkt(agg_bounding_box, &members);
    assert!(same(&rect, "POLYGON((0 0, 4 0, 4 3, 0 3, 0 0))"), "{rect}");
    let hull = wkt(agg_convex_hull, &members);
    assert!(same(&hull, "POLYGON((0 0, 4 1, 2 3, 0 0))"), "{hull}");
    for f in [agg_bounding_box, agg_convex_hull] {
        assert!(f(&all(&["POINT EMPTY", "LINESTRING EMPTY"])).is_err());
    }
}

#[test]
fn union_dissolves_surfaces() {
    // Two pairs of neighbours, and one square apart from them.
    let squares = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (9.0, 9.0)];
    let squares: Vec<_> = squares.iter().map(|(x, y)| square(*x, *y, 1.0)).collect();
    let union = agg_union(&squares).unwrap().unwrap().to_wkt_literal();
    let expected = "MULTIPOLYGON(((0 0, 2 0, 2 2, 0 2, 0 0)), ((9 9, 10 9, 10 10, 9 10, 9 9)))";
    assert!(
        union.starts_with("MULTIPOLYGON") && same(&union, expected),
        "{union}"
    );
    let block = agg_union(&squares[..4]).unwrap().unwrap().to_wkt_literal();
    assert!(block.starts_with("POLYGON"), "{block}");
}

#[test]
fn union_keeps_a_part_for_each_kind_of_geometry() {
    let surface = "POLYGON((0 0, 1 0, 1 1, 0 0))";
    assert_eq!(
        wkt(agg_union, &["POINT(1 1)", "POINT(2 2)", "POINT(1 1)"]),
        "MULTIPOINT((1 1),(2 2))"
    );
    assert_eq!(
        wkt(agg_union, &["LINESTRING(0 0, 1 1)", "LINESTRING(5 5, 6 6)"]),
        "MULTILINESTRING((0 0,1 1),(5 5,6 6))"
    );
    let mixed = [
        "LINESTRING(5 5, 6 6)",
        surface,
        "GEOMETRYCOLLECTION(POINT(7 7), POINT EMPTY)",
    ];
    let mixed = wkt(agg_union, &mixed);
    let kinds = "GEOMETRYCOLLECTION(MULTIPOINT((7 7)),LINESTRING(5 5,6 6),POLYGON(";
    assert!(mixed.starts_with(kinds), "{mixed}");
    // One member stays as it is, and empty ones add nothing.
    assert_eq!(wkt(agg_union, &["POINT(1 1)"]), "POINT(1 1)");
    assert!(same(
        &wkt(agg_union, &["POINT EMPTY", surface, "POINT EMPTY"]),
        surface
    ));
    assert!(parse_wkt_literal(&wkt(agg_union, &["POINT EMPTY", "LINESTRING EMPTY"])).is_ok());
}

#[test]
fn union_equals_one_union_after_the_other() {
    let mut rng = StdRng::seed_from_u64(3066);
    for round in 0..40 {
        let n = rng.random_range(2..40);
        let squares: Vec<_> = (0..n)
            .map(|_| {
                // Whole numbers, so that the overlays are exact.
                let [x, y] = [0; 2].map(|_| f64::from(rng.random_range(0..200)));
                square(x, y, f64::from(rng.random_range(1..40)))
            })
            .collect();
        let union = agg_union(&squares).unwrap().unwrap();
        let mut fold = squares[0].clone();
        for s in &squares[1..] {
            fold = geof::union(&fold, s).unwrap();
        }
        let [a, b] = [&union, &fold].map(|g| g.geometry.unsigned_area());
        assert_eq!(a, b, "round {round}");
        let matrix = union.geometry.relate(&fold.geometry);
        assert!(matrix.is_equal_topo(), "round {round}: {matrix:?}");
    }
}

#[test]
fn members_need_compatible_coordinates() {
    let web_mercator = "<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(1 1)";
    // Latitude comes first in EPSG:4326, and the result is in the CRS of the first member.
    let lat_long = "<http://www.opengis.net/def/crs/EPSG/0/4326> POINT(50 10)";
    for f in [agg_bounding_box as Aggregate, agg_convex_hull, agg_union] {
        assert!(f(&[]).unwrap().is_none());
        let mixed = f(&all(&["POINT(1 1)", web_mercator]));
        assert!(matches!(mixed, Err(GeoError::CrsMismatch(..))), "{mixed:?}");
    }
    assert_eq!(
        wkt(agg_union, &["POINT(11 51)", lat_long]),
        "MULTIPOINT((11 51),(10 50))"
    );
    let result = wkt(agg_union, &[lat_long, "POINT(11 51)"]);
    assert!(
        result.ends_with("4326> MULTIPOINT((50 10),(51 11))"),
        "{result}"
    );
}

/// Two sets of strips that cross each other in far more places than one overlay may have.
#[test]
fn union_is_limited_like_an_overlay() {
    let strip = |i: u32, wide: bool| {
        let (a, b) = (f64::from(i), f64::from(i) + 0.5);
        let (x, y, r, t) = if wide {
            (0.0, a, 400.0, b)
        } else {
            (a, 0.0, b, 400.0)
        };
        let strip = format!("POLYGON(({x} {y}, {r} {y}, {r} {t}, {x} {t}, {x} {y}))");
        parse_wkt_literal(&strip).unwrap()
    };
    let strips: Vec<_> = (0..800).map(|i| strip(i / 2, i % 2 == 0)).collect();
    assert!(matches!(agg_union(&strips), Err(GeoError::Unsupported(_))));
    assert!(agg_union(&strips[..20]).is_ok());
}

const SHAPES: &str = r#"
    @prefix ex: <http://ex/> .
    @prefix geo: <http://www.opengis.net/ont/geosparql#> .
    ex:a ex:in ex:north ; ex:shape "POLYGON((0 0, 1 0, 1 1, 0 1, 0 0))"^^geo:wktLiteral .
    ex:b ex:in ex:north ; ex:shape "POLYGON((1 0, 2 0, 2 1, 1 1, 1 0))"^^geo:wktLiteral .
    ex:c ex:in ex:south ; ex:shape "POINT(3 4)"^^geo:wktLiteral .
    ex:d ex:in ex:south ; ex:shape "POINT(3 4)"^^geo:wktLiteral .
    ex:e ex:in ex:east  ; ex:shape "POINT(5 5)"^^geo:wktLiteral .
    ex:f ex:in ex:east .
    ex:g ex:in ex:west  ; ex:shape "somewhere" .
"#;

/// The rows of a query, each value as its lexical form, sorted.
fn run(select: &str) -> Vec<Vec<Option<String>>> {
    let graph = Graph::load_str(SHAPES, "turtle").unwrap();
    let query = format!(
        "PREFIX ex: <http://ex/>
         PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
         {select}"
    );
    let result = sparq_engine::with_functions(&geof_registry(), || {
        sparq_engine::query_with_aggregates(&graph, &query, &geof_aggregate_registry())
    });
    let text = |term: &Option<oxrdf::Term>| match term {
        Some(oxrdf::Term::Literal(l)) => Some(l.value().to_string()),
        other => other.as_ref().map(ToString::to_string),
    };
    let mut rows: Vec<Vec<_>> = result
        .unwrap()
        .rows
        .iter()
        .map(|row| row.iter().map(text).collect())
        .collect();
    rows.sort();
    rows
}

#[test]
fn a_group_without_a_geometry_for_each_member_has_no_value() {
    let rows = run("SELECT ?r (geof:aggUnion(?w) AS ?u) WHERE {
        ?s ex:in ?r . OPTIONAL { ?s ex:shape ?w } } GROUP BY ?r");
    let value = |name: &str| {
        let region = Some(format!("<http://ex/{name}>"));
        rows.iter().find(|row| row[0] == region).unwrap()[1].clone()
    };
    assert!(same(
        &value("north").unwrap(),
        "POLYGON((0 0, 2 0, 2 1, 0 1, 0 0))"
    ));
    assert_eq!(value("south").unwrap(), "MULTIPOINT((3 4))");
    assert_eq!(value("east"), None);
    assert_eq!(value("west"), None);
    let bound = run("SELECT (geof:aggUnion(?w) AS ?u) WHERE {
        ?s ex:in ex:east . OPTIONAL { ?s ex:shape ?w } FILTER(BOUND(?w)) }");
    assert_eq!(bound, [[Some("POINT(5 5)".to_string())]]);
}

#[test]
fn aggregates_and_functions_work_in_one_query() {
    let rows = run("SELECT (geof:maxX(geof:aggBoundingBox(?w)) AS ?x)
                           (geof:aggConvexHull(DISTINCT ?w) AS ?hull)
                    WHERE { ?s ex:in ex:north ; ex:shape ?w FILTER(geof:minX(?w) < 2) }");
    assert_eq!(rows[0][0].as_deref().map(|x| x.parse()), Some(Ok(2.0)));
    let hull = rows[0][1].as_deref().unwrap();
    assert!(same(hull, "POLYGON((0 0, 2 0, 2 1, 0 1, 0 0))"), "{hull}");
}

#[test]
fn an_empty_group_has_no_value() {
    let none = run(
        "SELECT (geof:aggUnion(?w) AS ?u) (geof:aggBoundingBox(?w) AS ?b)
                    WHERE { ?s ex:nowhere ?w }",
    );
    assert_eq!(none, [[None, None]]);
}
