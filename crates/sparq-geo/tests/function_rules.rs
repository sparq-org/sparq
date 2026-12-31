//! Rules of the `geof:` functions that no other test checked. Most of them were found by
//! planting faults (#2625).

use geo_types::{Coord, Geometry, Line, LineString, MultiLineString};
use sparq_geo::{geof, parse_wkt_literal, GeoError, GeoGeometry};

type Operation = fn(&GeoGeometry, &GeoGeometry) -> Result<GeoGeometry, GeoError>;

fn read(wkt: &str) -> GeoGeometry {
    parse_wkt_literal(wkt).unwrap()
}

fn check(operation: Operation, a: &str, b: &str, expected: &str) {
    let result = operation(&read(a), &read(b)).unwrap().to_wkt_literal();
    assert_eq!(result, expected, "{a} {b}");
}

#[test]
fn a_hole_adds_to_the_perimeter() {
    let area = "0 0,4 0,4 4,0 4,0 0";
    let length = |wkt: &str| geof::metric_perimeter(&read(wkt)).unwrap();
    let outside = length(&format!("POLYGON(({area}))"));
    let both = length(&format!("POLYGON(({area}),(1 1,1 3,3 3,3 1,1 1))"));
    // The hole is half as wide, and both are measured on the same scale.
    assert!((both / outside - 1.5).abs() < 1e-12, "{both} {outside}");
}

#[test]
fn simplify_drops_a_vertex_exactly_at_the_tolerance() {
    for (tolerance, expected) in [
        (0.99, "LINESTRING(0 0,1 1,2 0)"),
        (1.0, "LINESTRING(0 0,2 0)"),
    ] {
        let result = geof::simplify(&read("LINESTRING(0 0,1 1,2 0)"), tolerance).unwrap();
        assert_eq!(result.to_wkt_literal(), expected);
    }
}

#[test]
fn simplify_keeps_a_ring_of_four_coordinates() {
    for (ring, expected) in [
        ("0 0,4 0,4 4,0 4,0 0", "0 0,4 0,4 4,0 4,0 0"),
        // One vertex can go, the next one has to stay.
        ("0 0,5 -0.1,10 0,5 0.1,0 0", "0 0,10 0,5 0.1,0 0"),
        (
            "0 0,3 -0.1,5 -0.1,7 -0.1,10 0,5 0.1,0 0",
            "0 0,10 0,5 0.1,0 0",
        ),
    ] {
        let result = geof::simplify(&read(&format!("POLYGON(({ring}))")), 6.0).unwrap();
        assert_eq!(result.to_wkt_literal(), format!("POLYGON(({expected}))"));
    }
}

#[test]
fn an_end_of_an_even_number_of_lines_is_no_boundary() {
    let boundary = |wkt: &str| geof::boundary(&read(wkt)).unwrap().to_wkt_literal();
    for (lines, expected) in [
        ("(0 0,1 1)", "MULTIPOINT((0 0),(1 1))"),
        ("(0 0,1 1),(1 1,2 0)", "MULTIPOINT((0 0),(2 0))"),
        (
            "(0 0,1 1),(1 1,2 0),(1 1,1 2)",
            "MULTIPOINT((0 0),(1 1),(2 0),(1 2))",
        ),
        (
            "(0 0,1 1),(1 1,2 0),(1 1,1 2),(1 3,1 1)",
            "MULTIPOINT((0 0),(2 0),(1 2),(1 3))",
        ),
        // Zero has two spellings.
        ("(1 1,0 -0.0),(-0.0 0,2 2)", "MULTIPOINT((1 1),(2 2))"),
        // A closed line has no end, also where another line starts.
        ("(0 0,1 0,1 1,0 0)", "MULTIPOINT EMPTY"),
        ("(0 0,1 0,1 1,0 0),(0 0,-5 0)", "MULTIPOINT((0 0),(-5 0))"),
        ("EMPTY,(0 0,1 1)", "MULTIPOINT((0 0),(1 1))"),
    ] {
        assert_eq!(
            boundary(&format!("MULTILINESTRING({lines})")),
            expected,
            "{lines}"
        );
    }
    assert_eq!(boundary("LINESTRING EMPTY"), "MULTIPOINT EMPTY");
}

#[test]
fn a_line_without_a_part_is_one_line() {
    for (a, b, expected) in [
        ("0 0,4 0,4 4", "9 9,8 8", "LINESTRING(0 0,4 0,4 4)"),
        (
            "0 0,4 0,4 4",
            "1 0,2 0",
            "MULTILINESTRING((0 0,1 0),(2 0,4 0,4 4))",
        ),
        ("0 0,4 0,4 4", "0 0,2 0", "LINESTRING(2 0,4 0,4 4)"),
        ("0 0,4 0,4 4", "4 9,4 1", "LINESTRING(0 0,4 0,4 1)"),
        (
            "0 0,4 0,4 4",
            "2 0,4 0,4 3",
            "MULTILINESTRING((0 0,2 0),(4 3,4 4))",
        ),
        // Parts that overlap or touch, and one inside another.
        (
            "0 0,9 0",
            "5 0,2 0,6 0,7 0",
            "MULTILINESTRING((0 0,2 0),(7 0,9 0))",
        ),
        (
            "0 0,9 0",
            "1 0,8 0,2 0,3 0",
            "MULTILINESTRING((0 0,1 0),(8 0,9 0))",
        ),
        // Nothing is left, and the line stands still for a moment.
        ("0 0,4 0,4 4", "0 0,4 0,4 4", "MULTILINESTRING EMPTY"),
        (
            "0 0,4 0,4 0,4 4",
            "1 0,2 0",
            "MULTILINESTRING((0 0,1 0),(2 0,4 0,4 4))",
        ),
        // Ordinates are the ones of the operands. A calculation from the length of the
        // segment gives 6.699999999999999 and 2.0999999999999996.
        ("2.6 0,8.4 0", "6.7 0,8.4 0", "LINESTRING(2.6 0,6.7 0)"),
        (
            "8.2 0,2.1 0,2.1 5",
            "8.2 0,7 0",
            "LINESTRING(7 0,2.1 0,2.1 5)",
        ),
    ] {
        check(
            geof::difference,
            &format!("LINESTRING({a})"),
            &format!("LINESTRING({b})"),
            expected,
        );
    }
}

#[test]
fn points_that_differ_by_rounding_are_one_point() {
    // The points are kept in cells of 4e-12, and these pairs lie on both sides of a border.
    let near = [("1e-13", "-1e-13"), ("-1e-13", "1e-13")];
    for (a, b) in near {
        for (p, q) in [
            (format!("{a} 5"), format!("{b} 5")),
            (format!("5 {a}"), format!("5 {b}")),
            (format!("{a} {a}"), format!("{b} {b}")),
            (format!("{a} {b}"), format!("{b} {a}")),
        ] {
            let union = geof::union(&read(&format!("POINT({p})")), &read(&format!("POINT({q})")));
            let Geometry::MultiPoint(points) = union.unwrap().geometry else {
                panic!()
            };
            assert_eq!(points.0.len(), 1, "{p} {q}");
        }
    }
    check(
        geof::union,
        "POINT(1 1)",
        "POINT(1.00000000001 1)",
        "MULTIPOINT((1 1),(1.00000000001 1))",
    );
}

#[test]
fn empty_parts_leave_no_trace() {
    let line = "LINESTRING(0 0,1 1)";
    for empty in [
        "LINESTRING EMPTY",
        "GEOMETRYCOLLECTION(LINESTRING EMPTY,POLYGON EMPTY)",
    ] {
        check(geof::union, empty, line, line);
        check(geof::union, line, empty, line);
        check(geof::difference, line, empty, line);
        check(geof::sym_difference, empty, line, line);
    }
    let with_empty = "GEOMETRYCOLLECTION(LINESTRING EMPTY,LINESTRING(0 0,1 1),POINT EMPTY)";
    check(geof::intersection, with_empty, line, line);
    check(
        geof::union,
        with_empty,
        line,
        "MULTILINESTRING((0 0,1 1),(0 0,1 1))",
    );
}

/// WKT has no geometry of a single segment, but the functions accept one.
#[test]
fn a_segment_is_a_line_of_two_points() {
    let (a, b) = (Coord { x: 0.0, y: 0.0 }, Coord { x: 4.0, y: 2.0 });
    let segment = GeoGeometry::new(Line::new(a, b).into());
    let line = GeoGeometry::new(LineString(vec![a, b]).into());
    let area = read("POLYGON((1 -5,3 -5,3 5,1 5,1 -5))");
    let operations: [Operation; 4] = [
        geof::intersection,
        geof::union,
        geof::difference,
        geof::sym_difference,
    ];
    for operation in &operations[..] {
        for other in [&area, &line] {
            let same = |g: &GeoGeometry| match &g.geometry {
                Geometry::Line(l) => Geometry::LineString((*l).into()),
                Geometry::GeometryCollection(parts) => Geometry::GeometryCollection(
                    parts
                        .iter()
                        .map(|g| match g {
                            Geometry::Line(l) => LineString::from(*l).into(),
                            g => g.clone(),
                        })
                        .collect(),
                ),
                g => g.clone(),
            };
            let results = [&segment, &line].map(|g| same(&operation(g, other).unwrap()));
            assert_eq!(results[0], results[1]);
        }
    }
    assert_eq!(
        geof::difference(&segment, &area).unwrap().geometry,
        MultiLineString(vec![
            LineString(vec![a, Coord { x: 1.0, y: 0.5 }]),
            LineString(vec![Coord { x: 3.0, y: 1.5 }, b]),
        ])
        .into()
    );
}
