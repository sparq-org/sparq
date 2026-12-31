//! Rules of the `GeoIndex` that no other test checked. Most of them were found by planting
//! faults (#2625).

use geo_types::Point;
use oxrdf::{Literal, NamedNode, Term};
use sparq_core::Graph;
use sparq_geo::{vocab, GeoIndex};

const PREFIX: &str = "PREFIX geo: <http://www.opengis.net/ont/geosparql#>\n";

fn iri(name: &str) -> Term {
    Term::NamedNode(NamedNode::new_unchecked(name))
}

fn geo(name: &str) -> Term {
    iri(&format!("{}{name}", vocab::GEO_NS))
}

fn wkt(text: &str) -> Term {
    Term::Literal(Literal::new_typed_literal(
        text,
        NamedNode::new_unchecked(vocab::WKT_LITERAL),
    ))
}

fn load(turtle: &str) -> Graph {
    Graph::load_str(&format!("{PREFIX}{turtle}"), "turtle").unwrap()
}

/// The object of the only triple.
fn object_of(graph: &Graph) -> Term {
    let scan = graph
        .store()
        .scan(&graph.pattern(None, None, None).unwrap());
    let [_, _, object] = scan.to_spo(scan.rows.iter().next().unwrap());
    graph.dict().term(object)
}

/// Applies the batch to the graph and to the index.
fn update(graph: &mut Graph, index: &mut GeoIndex, inserts: &[[Term; 3]], deletes: &[[Term; 3]]) {
    graph.apply_delta(inserts, deletes).unwrap();
    index.apply_delta(graph, inserts, deletes);
}

/// The entity and the node of each entry.
fn entries(index: &GeoIndex) -> Vec<(String, String)> {
    let mut all: Vec<_> = index
        .entries()
        .map(|e| (e.entity.to_string(), e.node.to_string()))
        .collect();
    all.sort();
    all
}

/// Objects that are no place in degrees, one for each reason.
const BAD: [&str; 7] = [
    "\"POINT(1 2)\"",
    "\"POINT(1 2)\"@en",
    "\"POINT(1 2)\"^^<urn:geometry>",
    "<urn:place>",
    "\"POINT(1\"^^geo:wktLiteral",
    "\"POINT EMPTY\"^^geo:wktLiteral",
    "\"<http://www.opengis.net/def/crs/EPSG/0/3857> POINT(1 2)\"^^geo:wktLiteral",
];

#[test]
fn objects_that_are_no_place_are_counted_in_every_graph() {
    for bad in BAD {
        let graph = load(&format!(
            "<urn:a> geo:asWKT {bad} . <urn:b> geo:asWKT \"POINT(1 2)\"^^geo:wktLiteral ."
        ));
        let index = GeoIndex::build(&graph);
        assert_eq!((index.len(), index.skipped()), (1, 1), "{bad}");
        assert!(!index.is_empty());
    }
    let all = BAD.join(", ");
    let trig = format!(
        "{PREFIX} <urn:a> geo:asWKT {all} . GRAPH <urn:g> {{ <urn:a> geo:asWKT {all} }}
         GRAPH <urn:h> {{ <urn:b> geo:asWKT 7 }}"
    );
    let index = GeoIndex::build(&Graph::load_dataset(&trig, "trig").unwrap());
    assert_eq!((index.len(), index.skipped()), (0, 2 * BAD.len() + 1));
    assert!(index.is_empty());
}

#[test]
fn an_update_counts_objects_that_are_no_place() {
    let mut graph = load("<urn:b> geo:asWKT \"POINT(1 2)\"^^geo:wktLiteral .");
    let mut index = GeoIndex::build(&graph);
    for (i, bad) in BAD.iter().enumerate() {
        let object = object_of(&load(&format!("<urn:a> geo:asWKT {bad} .")));
        update(
            &mut graph,
            &mut index,
            &[[iri(&format!("urn:a{i}")), geo("asWKT"), object]],
            &[],
        );
        assert_eq!((index.len(), index.skipped()), (1, i + 1), "{bad}");
    }
}

#[test]
fn an_update_follows_both_links_from_a_feature() {
    for link in ["hasGeometry", "hasDefaultGeometry"] {
        let mut graph = load("<urn:g> geo:asWKT \"POINT(1 2)\"^^geo:wktLiteral .");
        let mut index = GeoIndex::build(&graph);
        let own = vec![("<urn:g>".to_string(), "<urn:g>".to_string())];
        assert_eq!(entries(&index), own);

        let links = [
            [iri("urn:f"), geo(link), iri("urn:g")],
            [iri("urn:e"), geo(link), iri("urn:g")],
        ];
        update(&mut graph, &mut index, &links, &[]);
        let owned = ["<urn:e>", "<urn:f>"].map(|f| (f.to_string(), "<urn:g>".to_string()));
        assert_eq!(entries(&index), owned, "{link}");
        assert_eq!(entries(&index), entries(&GeoIndex::build(&graph)));

        update(&mut graph, &mut index, &[], &links);
        assert_eq!(entries(&index), own, "{link}");
    }
}

#[test]
fn an_update_ignores_other_links_to_a_geometry() {
    let mut graph = load("<urn:g> geo:asWKT \"POINT(1 2)\"^^geo:wktLiteral, 7 .");
    let mut index = GeoIndex::build(&graph);
    assert_eq!((index.len(), index.skipped()), (1, 1));
    // Reading the node again would count its second object once more.
    update(
        &mut graph,
        &mut index,
        &[[iri("urn:f"), iri("urn:sees"), iri("urn:g")]],
        &[],
    );
    assert_eq!((index.len(), index.skipped()), (1, 1));
}

#[test]
fn a_feature_with_both_links_has_one_entry() {
    let both = "<urn:f> geo:hasGeometry <urn:g> ; geo:hasDefaultGeometry <urn:g> .";
    let place = "<urn:g> geo:asWKT \"POINT(1 2)\"^^geo:wktLiteral .";
    let index = GeoIndex::build(&load(&format!("{both}\n{place}")));
    let one = [("<urn:f>".to_string(), "<urn:g>".to_string())];
    assert_eq!(entries(&index), one);

    let mut graph = load(both);
    let mut index = GeoIndex::build(&graph);
    update(
        &mut graph,
        &mut index,
        &[[iri("urn:g"), geo("asWKT"), wkt("POINT(1 2)")]],
        &[],
    );
    assert_eq!(entries(&index), one);
}

#[test]
fn nearest_finds_places_at_every_distance() {
    // Each place is about three times as far from (0 0) as the one before.
    let mut turtle = String::new();
    let mut degrees = 1e-6;
    let mut far = Vec::new();
    while degrees < 170.0 {
        turtle.push_str(&format!(
            "<urn:{degrees}> geo:asWKT \"POINT({degrees} 0)\"^^geo:wktLiteral .\n"
        ));
        far.push(degrees);
        degrees *= 3.0;
    }
    turtle.push_str("<urn:180> geo:asWKT \"POINT(180 0)\"^^geo:wktLiteral .\n");
    far.push(180.0);
    let index = GeoIndex::build(&load(&turtle));
    for k in 0..=far.len() + 1 {
        let found = index.nearest(Point::new(0.0, 0.0), k);
        let names: Vec<String> = found.iter().map(|(entity, _)| entity.to_string()).collect();
        let want: Vec<String> = far.iter().take(k).map(|d| format!("<urn:{d}>")).collect();
        assert_eq!(names, want);
        for ((_, metres), degrees) in found.iter().zip(&far) {
            assert!(
                (metres / 111_195.08 - degrees).abs() < 1e-5 * degrees,
                "{metres} {degrees}"
            );
        }
    }
}

#[test]
fn a_shape_on_both_sides_of_the_antimeridian_is_found_once() {
    let index = GeoIndex::build(&load(
        "<urn:band> geo:asWKT \"LINESTRING(-179 1,0 1,179 1)\"^^geo:wktLiteral .
         <urn:west> geo:asWKT \"POINT(179.5 0)\"^^geo:wktLiteral .
         <urn:east> geo:asWKT \"POINT(-179.5 0)\"^^geo:wktLiteral .",
    ));
    for x in [179.9, -179.9, 180.0, -180.0, 540.0] {
        let center = Point::new(x, 0.0);
        let mut found: Vec<String> = index
            .within_distance(center, 300_000.0, None)
            .iter()
            .map(|(entity, _)| entity.to_string())
            .collect();
        found.sort();
        assert_eq!(found, ["<urn:band>", "<urn:east>", "<urn:west>"], "{x}");
        assert_eq!(index.within_distance_literals(center, 300_000.0).len(), 3);
    }
}

#[test]
fn a_center_beyond_a_pole_is_a_place_on_the_other_side() {
    let index = GeoIndex::build(&load(
        "<urn:north> geo:asWKT \"POINT(-100 80)\"^^geo:wktLiteral .
         <urn:south> geo:asWKT \"POINT(-100 -80)\"^^geo:wktLiteral .",
    ));
    for (y, name) in [(100.0, "<urn:north>"), (-100.0, "<urn:south>")] {
        let found = index.within_distance(Point::new(80.0, y), 1_000.0, None);
        let names: Vec<String> = found.iter().map(|(entity, _)| entity.to_string()).collect();
        assert_eq!(names, [name]);
    }
}
