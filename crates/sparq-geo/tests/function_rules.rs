//! Rules of the `geof:` functions that no other test checked. Most of them were found by
//! planting faults (#2625).

use geo_types::{Coord, Geometry, Line, LineString, MultiLineString};
use sparq_geo::{geof, parse_wkt_literal, GeoError, GeoGeometry, Unit};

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
    let near = [("1e-13", "-1e-13"), ("-1e-13", "1e-13"), ("0", "-0.0")];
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
    // More than rounding, in the next cell and further away.
    for far in ["3e-12", "-3e-12", "1e-11"] {
        for q in [
            format!("{far} 0"),
            format!("0 {far}"),
            format!("{far} {far}"),
        ] {
            let union = geof::union(&read("POINT(0 0)"), &read(&format!("POINT({q})")));
            let expected = read(&format!("MULTIPOINT((0 0),({q}))"));
            assert_eq!(union.unwrap(), expected, "{q}");
        }
    }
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

#[test]
fn simple_curves_meet_only_at_their_ends() {
    let simple = [
        "LINESTRING(0 0,1 0,1 1,0 1,0 0)",
        // The same place several times in a row is one vertex, and here only one place.
        "LINESTRING(0 0,0 0,1 0,1 0,1 1,1 1)",
        "LINESTRING(0 0,1 0,1 1,0 0,0 0)",
        "LINESTRING(3 3,3 3)",
        // Neighbours in a line may be close to each other, and their boxes may overlap.
        "LINESTRING(0 0,4 1,0 2,4 3)",
        "MULTILINESTRING((0 0,1 1),(1 1,2 0))",
        "MULTILINESTRING((0 0,1 1),(2 0,1 1),(1 1,1 2))",
        "MULTILINESTRING((0 0,1 0,1 1,0 0),(2 0,3 0,3 1,2 0))",
        // A gap of 1e-13 between two places is a gap.
        "LINESTRING(0 0,0.0000000000001 0,1 1)",
        "MULTIPOINT((0 0),(0.0000000000001 0))",
        "MULTIPOINT((0 1),(1 0),(1 1))",
    ];
    let not_simple = [
        // A touch in the middle of a segment, at either side.
        "LINESTRING(0 0,4 0,4 2,2 0)",
        "LINESTRING(2 0,4 2,4 0,0 0)",
        // Back along the same way, and around twice.
        "LINESTRING(0 0,4 0,2 0)",
        "LINESTRING(0 0,1 0,1 1,0 0,1 0,1 1,0 0)",
        // The end of the last segment is the start of the second one.
        "LINESTRING(0 0,1 0,1 1,0 1,1 0)",
        // Closed, with a second meeting besides the end.
        "LINESTRING(0 0,2 2,2 0,0 2,0 0)",
        // Two members share a point that is no end of one of them, or of none.
        "MULTILINESTRING((0 0,2 0),(1 0,1 1))",
        "MULTILINESTRING((1 1,1 0),(0 0,2 0))",
        "MULTILINESTRING((0 0,1 1,2 2),(0 2,1 1,2 0))",
        "MULTILINESTRING((0 0,2 0),(1 0,3 0))",
        "MULTILINESTRING((0 0,1 1),(0 0,1 1))",
        // A closed member has no ends, wherever it starts.
        "MULTILINESTRING((0 0,1 0,1 1,0 0),(0 0,-1 0))",
        "MULTILINESTRING((0 0,-1 0),(0 0,1 0,1 1,0 0))",
        "MULTIPOINT((0 1),(1 0),(0 1))",
        "MULTIPOINT((0 0),(-0.0 0))",
        "MULTIPOINT((0 0),(0 -0.0))",
        "GEOMETRYCOLLECTION(POINT(0 0),LINESTRING(0 0,4 0,4 2,2 0))",
    ];
    for (list, expected) in [(&simple[..], true), (&not_simple[..], false)] {
        for wkt in list {
            assert_eq!(read(wkt).metadata().is_simple, expected, "{wkt}");
        }
    }
    let segment = Geometry::Line(Line::new((0.0, 0.0), (1.0, 0.0)));
    assert!(GeoGeometry::new(segment).metadata().is_simple);
}

#[test]
fn a_long_line_is_checked_quickly() {
    // Comparing every segment with every other one would take minutes.
    let zigzag: LineString = (0..50_000)
        .map(|i| (f64::from(i), f64::from(i % 2)))
        .collect();
    let mut crossed = zigzag.clone();
    crossed.0.push(Coord { x: 100.0, y: 0.5 });
    for (line, expected) in [(zigzag, true), (crossed, false)] {
        let geometry = GeoGeometry::new(Geometry::LineString(line));
        assert_eq!(geometry.metadata().is_simple, expected);
    }
}

#[test]
fn very_small_numbers_are_zero_and_very_large_ones_an_error() {
    for (x, expected) in [
        ("1e-50", Some(1e-50)),
        ("9e-51", Some(0.0)),
        ("-9e-51", Some(0.0)),
        ("-1e50", Some(-1e50)),
        ("1.1e50", None),
        ("-1.1e50", None),
    ] {
        let x_of = |g: GeoGeometry| match g.geometry {
            Geometry::Point(p) => p.x(),
            other => panic!("{other:?}"),
        };
        let found = parse_wkt_literal(&format!("POINT({x} 1)")).ok().map(x_of);
        assert_eq!(found, expected, "{x}");
    }
}

#[test]
fn a_hole_of_one_point_is_no_hole() {
    // WKT allows such a ring. The area around it stays an area.
    let area = read("POLYGON((0 0,4 0,4 4,0 4,0 0),(1 1))");
    let point = read("POINT(3 2)");
    assert_eq!(geof::distance(&area, &point, Unit::Degree).unwrap(), 0.0);
    let grown = geof::buffer(&area, 1.0, Unit::Degree).unwrap();
    assert!(geof::sf_contains(&grown, &point).unwrap());
}

#[test]
fn a_line_that_goes_back_loses_nothing_to_another_line() {
    let back = "LINESTRING(0 0,4 0,2 0)";
    check(geof::difference, back, "LINESTRING(9 9,8 8)", back);
    let rest = "MULTILINESTRING((0 0,2.5 0),(3 0,4 0,3 0),(2.5 0,2 0))";
    check(geof::difference, back, "LINESTRING(2.5 0,3 0)", rest);
}

#[test]
fn a_common_border_is_one_line_wherever_a_ring_begins() {
    // The first edge is shorter than the grid of the overlay, and lies on the border.
    let left = "POLYGON((0 5,0 5.000000000000001,0 9,-9 9,-9 0,0 0,0 5))";
    let right = "POLYGON((0 0,9 0,9 9,0 9,0 5,0 0))";
    for (a, b) in [(left, right), (right, left)] {
        let border = geof::intersection(&read(a), &read(b)).unwrap();
        match &border.geometry {
            Geometry::LineString(line) => {
                assert_eq!((line.0[0].x, line.0[line.0.len() - 1].x), (0.0, 0.0));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn many_points_are_collected_quickly() {
    // Comparing every point with every other one would take minutes.
    let points = |from: u32| {
        let coords = (from..from + 100_000).map(|i| (f64::from(i % 400), f64::from(i / 400)));
        GeoGeometry::new(Geometry::MultiPoint(coords.collect()))
    };
    match geof::union(&points(0), &points(50_000)).unwrap().geometry {
        Geometry::MultiPoint(all) => assert_eq!(all.0.len(), 150_000),
        other => panic!("{other:?}"),
    }
}

#[test]
fn text_and_typed_functions_agree() {
    let square = "POLYGON((0 0,1 0,1 1,0 1,0 0))";
    let line = "LINESTRING(0 0,1 0.1,2 0,2 2)";
    let (area, path) = (read(square), read(line));
    let same = |text: Result<f64, GeoError>, typed: Result<f64, GeoError>| {
        let value = text.unwrap();
        assert_eq!(value, typed.unwrap());
        // A degree is about 111 km.
        assert!(value > 1e5, "{value}");
    };
    same(geof::lex::metric_area(square), geof::metric_area(&area));
    same(
        geof::lex::metric_perimeter(square),
        geof::metric_perimeter(&area),
    );
    same(geof::lex::metric_length(line), geof::metric_length(&path));
    let simple = geof::lex::simplify(line, 0.5).unwrap();
    assert_eq!(simple, "LINESTRING(0 0,2 0,2 2)");
}
