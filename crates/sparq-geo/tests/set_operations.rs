//! `geof:intersection`, `union`, `difference` and `symDifference` on every combination of
//! geometry types: examples, and random shapes compared with an exact calculation.

use exact::{arrange, parts, random_geometry, Exact, Shape};
use geo::{Area, Distance, Euclidean, HasDimensions};
use geo_types::Geometry;
use rand::prelude::*;
use sparq_geo::{geof, parse_wkt_literal, GeoError, GeoGeometry};
use std::collections::HashSet;

#[path = "support/exact.rs"]
mod exact;

type Operation = fn(&GeoGeometry, &GeoGeometry) -> Result<GeoGeometry, GeoError>;

/// The result as WKT.
fn wkt(operation: Operation, a: &str, b: &str) -> String {
    let [a, b] = [a, b].map(|g| parse_wkt_literal(g).unwrap());
    operation(&a, &b).unwrap().to_wkt_literal()
}

#[test]
fn intersection_includes_where_the_operands_only_touch() {
    let square = "POLYGON((0 0,2 0,2 2,0 2,0 0))";
    let square_with_hole = "POLYGON((0 0,9 0,9 9,0 9,0 0),(3 3,3 6,6 6,6 3,3 3))";
    for (a, b, expected) in [
        // Surfaces: a corner, an edge, a part of an edge, a corner on an edge, and all of it.
        (
            square,
            "POLYGON((2 2,3 2,3 3,2 3,2 2))",
            "MULTIPOINT((2 2))",
        ),
        (
            square,
            "POLYGON((2 0,3 0,3 2,2 2,2 0))",
            "LINESTRING(2 0,2 2)",
        ),
        (
            square,
            "POLYGON((2 1,3 1,3 5,2 5,2 1))",
            "LINESTRING(2 1,2 2)",
        ),
        (square, "POLYGON((1 2,2 4,0 4,1 2))", "MULTIPOINT((1 2))"),
        (
            square,
            "POLYGON((1 1,5 1,5 5,-2 5,-2 -2,0 -2,0 0,-1 0,-1 3,1 3,1 1))",
            "GEOMETRYCOLLECTION(MULTIPOINT((0 0)),POLYGON((1 2,1 1,2 1,2 2,1 2)))",
        ),
        // Around a corner, also where the ring of the operand starts.
        (
            square,
            "POLYGON((-1 -1,2 -1,2 0,0 0,0 2,-1 2,-1 -1))",
            "LINESTRING(0 2,0 0,2 0)",
        ),
        // A surface that fills a hole.
        (
            square_with_hole,
            "POLYGON((3 3,6 3,6 6,3 6,3 3))",
            "LINESTRING(3 3,3 6,6 6,6 3,3 3)",
        ),
        (
            square_with_hole,
            "POLYGON((3 3,6 4,4 6,3 3))",
            "MULTIPOINT((3 3),(4 6),(6 4))",
        ),
        // Curves and surfaces: a corner of the surface inside a segment, next to a piece.
        (
            "LINESTRING(1 3,3 1,1 1)",
            square,
            "GEOMETRYCOLLECTION(MULTIPOINT((2 2)),LINESTRING(2 1,1 1))",
        ),
        ("LINESTRING(1 1,1 1)", square, "MULTIPOINT((1 1))"),
        // Points where two parts of the other operand end.
        (
            "POINT(1 1)",
            "MULTILINESTRING((0 0,1 1),(1 1,2 0))",
            "MULTIPOINT((1 1))",
        ),
        (
            "POINT(1 1)",
            "MULTIPOLYGON(((0 0,1 0,1 1,0 1,0 0)),((1 1,2 1,2 2,1 2,1 1)))",
            "MULTIPOINT((1 1))",
        ),
        // Curves that cross where another part of theirs overlaps.
        (
            "MULTILINESTRING((4 1,5 1,1 3,2 3,4 1))",
            "LINESTRING(1 3,5 1)",
            "LINESTRING(5 1,1 3)",
        ),
        (square, "POLYGON((5 5,6 5,6 6,5 5))", "MULTIPOLYGON EMPTY"),
        (square, "LINESTRING(5 5,6 5)", "MULTIPOINT EMPTY"),
    ] {
        for (a, b) in [(a, b), (b, a)] {
            let result = wkt(geof::intersection, a, b);
            let [got, want] = [&*result, expected].map(|g| parse_wkt_literal(g).unwrap());
            let is_same = got.geometry.is_empty() && want.geometry.is_empty()
                || geof::sf_equals(&got, &want).unwrap();
            let kind = |g: &str| g.split('(').next().map(str::to_owned);
            assert!(
                is_same && kind(&result) == kind(expected),
                "{a} and {b}: {result}"
            );
        }
    }
}

#[test]
fn clipped_lines_keep_decimal_ordinates() {
    let square = "POLYGON((0 0,1 0,1 1,0 1,0 0))";
    let line = "LINESTRING(0.1 0.2,0.3 0.7)";
    assert_eq!(wkt(geof::intersection, line, square), line);
    // Where they cross too, if the decimals fit the grid.
    let line = "LINESTRING(0.1 0.2,1.7 0.4)";
    assert_eq!(
        wkt(geof::intersection, line, square),
        "LINESTRING(0.1 0.2,1 0.3125)"
    );
    assert_eq!(
        wkt(geof::difference, line, square),
        "LINESTRING(1 0.3125,1.7 0.4)"
    );
    assert_eq!(
        wkt(
            geof::intersection,
            "POLYGON((0.3 0.1,2.3 0.5,0.3 0.5,0.3 0.1))",
            square
        ),
        "POLYGON((0.3 0.5,0.3 0.1,1 0.24,1 0.5,0.3 0.5))"
    );
}

#[test]
fn the_parts_of_a_collection_count_one_by_one() {
    let [a, b] = [
        "GEOMETRYCOLLECTION(POINT(9 9),LINESTRING(0 1,4 1),POLYGON((0 0,2 0,2 2,0 2,0 0)))",
        "GEOMETRYCOLLECTION(POLYGON((1 0,3 0,3 2,1 2,1 0)),LINESTRING(8 9,9 9),POINT(0 0))",
    ];
    let is = |operation, expected| assert_eq!(wkt(operation, a, b), expected);
    is(
        geof::intersection,
        "GEOMETRYCOLLECTION(MULTIPOINT((9 9),(0 0)),LINESTRING(2 1,3 1),\
         POLYGON((1 2,1 0,2 0,2 2,1 2)))",
    );
    is(
        geof::difference,
        "GEOMETRYCOLLECTION(MULTILINESTRING((0 1,1 1),(3 1,4 1)),POLYGON((0 2,0 0,1 0,1 2,0 2)))",
    );
    is(
        geof::union,
        "GEOMETRYCOLLECTION(MULTIPOINT((9 9),(0 0)),MULTILINESTRING((0 1,4 1),(8 9,9 9)),\
         POLYGON((0 2,0 0,1 0,2 0,3 0,3 2,2 2,1 2,0 2)))",
    );
    // Nothing of the same or a higher dimension: the operand itself.
    let lines = "GEOMETRYCOLLECTION(LINESTRING(0 0,1 1),GEOMETRYCOLLECTION(LINESTRING(5 5,6 6)))";
    assert_eq!(wkt(geof::difference, lines, "POINT(0 0)"), lines);
    assert_eq!(wkt(geof::union, lines, "POINT EMPTY"), lines);
}

#[test]
fn random_set_operations_equal_an_exact_calculation() {
    const NEAR: f64 = 1e-6;
    let mut rng = StdRng::seed_from_u64(2874);
    for round in 0..4000 {
        let [a, b] = [round % 7, round / 7 % 7].map(|kind| random_geometry(&mut rng, kind));
        let (s, t) = (Shape::new(&a), Shape::new(&b));
        let (nodes, pieces) = arrange(&s, &t);
        let middles: HashSet<Exact> = pieces.iter().map(|[p, q]| p.middle(*q)).collect();

        let [a, b] = [a, b].map(|geometry| {
            let crs = parse_wkt_literal("POINT(0 0)").unwrap().crs;
            GeoGeometry { crs, geometry }
        });
        let of = |operation: Operation| operation(&a, &b).unwrap().geometry;
        let [both, all, rest, one] = [
            geof::intersection,
            geof::union,
            geof::difference,
            geof::sym_difference,
        ]
        .map(of);
        let context = || format!("{} and {}", a.to_wkt_literal(), b.to_wkt_literal());

        for (p, is_middle) in nodes
            .iter()
            .map(|p| (*p, false))
            .chain(middles.iter().map(|p| (*p, true)))
        {
            let [low_a, high_a] = s.has(p);
            let [low_b, high_b] = t.has(p);
            let (in_a, in_b) = (low_a || high_a, low_b || high_b);
            // What a difference keeps of `a` at `p`: `None` where it depends on the points
            // around `p`, because the result includes its boundary.
            let minus = |in_a: bool, high_a: bool, in_b: bool, other: &Shape| {
                if in_a && !in_b {
                    Some(true)
                } else if !in_a || other.has_inside(p) || is_middle && !high_a {
                    Some(false)
                } else {
                    None
                }
            };
            let from_a = minus(in_a, high_a, in_b, &t);
            let from_b = minus(in_b, high_b, in_a, &s);
            let from_one = match (from_a, from_b) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
            for (name, result, expected) in [
                ("intersection", &both, Some(in_a && in_b)),
                ("union", &all, Some(in_a || in_b)),
                ("difference", &rest, from_a),
                ("symDifference", &one, from_one),
            ] {
                let is_in = !result.is_empty() && Euclidean.distance(result, &p.geometry()) < NEAR;
                if let Some(expected) = expected {
                    assert_eq!(is_in, expected, "{name} of {}: {p:?} {result:?}", context());
                }
            }
        }

        let found = parts(&both);
        for (i, part) in found.iter().enumerate() {
            if let Geometry::Point(_) = part {
                let others = found[..i].iter().chain(&found[i + 1..]);
                let is_apart = |other| Euclidean.distance(part, other) > NEAR;
                assert!(others.into_iter().all(is_apart), "{}: {both:?}", context());
            }
        }
        if round % 7 == 6 || round / 7 % 7 == 6 {
            continue; // The surfaces of a collection can overlap.
        }
        assert_eq!(
            both.is_empty(),
            !geof::sf_intersects(&a, &b).unwrap(),
            "{}",
            context()
        );
        let area = |g: &Geometry<f64>| g.unsigned_area();
        let expected = [
            area(&a.geometry) - area(&both),
            area(&b.geometry) + area(&rest),
        ];
        for (got, expected) in [area(&rest), area(&all)].into_iter().zip(expected) {
            assert!(
                (got - expected).abs() < NEAR,
                "{got} {expected} {}",
                context()
            );
        }
    }
}
