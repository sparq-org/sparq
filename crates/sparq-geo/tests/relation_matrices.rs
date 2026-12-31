//! The DE-9IM matrices of lines that cross themselves and of collections: examples, and
//! random shapes of every type compared with an exact calculation.

use exact::{arrange, parts, random_geometry, Exact, Segment, Shape};
use geo_types::{Coord, Geometry, LineString, MultiLineString};
use rand::prelude::*;
use sparq_geo::{geof, parse_wkt_literal, GeoGeometry};

#[path = "support/exact.rs"]
mod exact;

/// Checks the matrix of `a` and `b`, and of `b` and `a`.
fn assert_matrix(a: &GeoGeometry, b: &GeoGeometry, matrix: &str) {
    let turned: String = [0, 3, 6, 1, 4, 7, 2, 5, 8].map(|i| &matrix[i..=i]).concat();
    for (a, b, matrix) in [(a, b, matrix), (b, a, &*turned)] {
        assert!(
            geof::relate(a, b, matrix).unwrap(),
            "{} and {} should be {matrix}",
            a.to_wkt_literal(),
            b.to_wkt_literal(),
        );
    }
}

#[test]
fn examples() {
    for (a, b, matrix) in [
        // One road of a network, where another crosses it without a common vertex.
        (
            "LINESTRING(0.1 0.2,0.7 0.9)",
            "MULTILINESTRING((0.1 0.2,0.7 0.9),(0.1 0.7,0.9 0.3))",
            "1FFF0F102",
        ),
        // The end of a line that crosses itself.
        (
            "LINESTRING(5 0,3 5)",
            "LINESTRING(0 2,4 3,5 0,3 5)",
            "1FF00F102",
        ),
        // Two lines cross at a point of the border.
        (
            "MULTILINESTRING((2 5,4 2),(4 5,3 2))",
            "POLYGON((3 3,5 3,5 7,3 7,3 3))",
            "1010F0212",
        ),
        // An end of a line on the line itself, and on the border.
        (
            "LINESTRING(3 2,5 0,4 3,5 3,1 1)",
            "POLYGON((0 1,3 1,3 3,0 3,0 1))",
            "1F1F0F212",
        ),
        (
            "LINESTRING(5 1,5 3)",
            "LINESTRING(5 3,0 2,5 2,1 3,5 1,5 3)",
            "1FF0FF1F2",
        ),
        // A line that runs over itself.
        (
            "LINESTRING(0 0,3 1)",
            "LINESTRING(0 0,3 1,0 0)",
            "1FF0FFFF2",
        ),
        // A line without a length counts as a point.
        (
            "MULTILINESTRING((0 1,0 1),(5 3,4 2))",
            "POLYGON((0 1,1 2,4 5,1 1,0 1))",
            "F01FF0212",
        ),
        // Two lines that make a ring have no boundary.
        (
            "MULTILINESTRING((0 0,1 0,1 1),(1 1,0 0))",
            "POINT(5 5)",
            "FF1FFF0F2",
        ),
        (
            "GEOMETRYCOLLECTION(LINESTRING(0 0,1 0,1 1),LINESTRING(1 1,0 0))",
            "POINT(5 5)",
            "FF1FFF0F2",
        ),
        // The border of a part of a collection inside the whole.
        (
            "POINT(2 1)",
            "GEOMETRYCOLLECTION(POLYGON((0 0,2 0,2 2,0 2,0 0)),POLYGON((2 0,4 0,4 2,2 2,2 0)))",
            "0FFFFF212",
        ),
        (
            "POLYGON((1 0,3 0,3 2,1 2,1 0))",
            "GEOMETRYCOLLECTION(POLYGON((0 0,2 0,2 2,0 2,0 0)),POLYGON((2 0,4 0,4 2,2 2,2 0)))",
            "2FF11F212",
        ),
        // The end of a line in a surface of the same collection, and a point at the end of
        // another line.
        (
            "MULTIPOINT((1 1),(5 5))",
            "GEOMETRYCOLLECTION(LINESTRING(1 1,5 5),POLYGON((0 0,2 0,2 2,0 2,0 0)),POINT(5 5))",
            "00FFFF212",
        ),
        // Lines with a common end that then run apart by less than an `f64` can show at the
        // place where another line crosses them.
        (
            "MULTILINESTRING((0 0,3 3),(0 2,2 0))",
            "LINESTRING(0 2,2 4e-16)",
            "0F1F00102",
        ),
        // A line along a border, with a gap between them that is thinner than an `f64` can
        // show at the middle of the line.
        (
            "POLYGON((24.2 -37.8,23.8 -37.0,23.7 -37.6,24.2 -37.8),(24.0 -37.4,23.9 -37.5,23.9 -37.4,24.0 -37.4))",
            "LINESTRING(24.0 -37.4,23.9 -37.2)",
            "102F01FF2",
        ),
        (
            "GEOMETRYCOLLECTION(POLYGON((24.0 -37.0,23.7 -37.3,24.4 -37.6,24.0 -37.0)),LINESTRING(23.9 -37.1,24.2 -37.8))",
            "LINESTRING(24.0 -37.0,23.9 -37.1)",
            "102F01FF2",
        ),
        (
            "GEOMETRYCOLLECTION(POLYGON((23.9 -37.9,24.4 -37.0,24.4 -37.4,23.9 -37.9)),POLYGON((23.9 -37.9,24.025 -37.675,24.4 -37.0,24.4 -37.199999999999996,23.9 -37.9)))",
            "LINESTRING(24.4 -37.199999999999996,24.025 -37.675)",
            "1F2F01FF2",
        ),
        // Two lines cross next to the point where two polygons almost touch.
        (
            "MULTIPOLYGON(((24.3 -37.199999999999996,24.4 -37.9,23.8 -37.5,24.3 -37.199999999999996)),((24.32 -37.339999999999996,24.84 -37.17999999999999,24.708 -37.395999999999994,24.32 -37.339999999999996)))",
            "MULTILINESTRING((24.3 -37.199999999999996,24.32 -37.339999999999996),(24.36 -37.62,24.310000000000002 -37.269999999999996))",
            "1F2101102",
        ),
    ] {
        let [a, b] = [a, b].map(|g| parse_wkt_literal(g).unwrap());
        assert_matrix(&a, &b, matrix);
    }
}

/// The matrix, from the places of the nodes, of the pieces between them, and of the points
/// next to each piece on both sides.
fn exact_matrix(a: &Geometry<f64>, b: &Geometry<f64>) -> String {
    const INSIDE: usize = 0;
    const BORDER: usize = 1;
    const OUTSIDE: usize = 2;
    let shapes = [Shape::new(a), Shape::new(b)];
    let (nodes, pieces) = arrange(&shapes[0], &shapes[1]);
    let mut cells = [['F'; 3]; 3];
    cells[OUTSIDE][OUTSIDE] = '2';
    let mut set = |[row, column]: [usize; 2], dimension: char| {
        let cell = &mut cells[row][column];
        if *cell == 'F' || *cell < dimension {
            *cell = dimension;
        }
    };
    let next_to = |[p, q]: Segment| {
        let m = p.middle(q);
        let (x, y) = (p.y * q.w - q.y * p.w, q.x * p.w - p.x * q.w);
        let w = p.w * q.w * 10_000_000;
        [1, -1].map(|s| Exact::new(m.x * w + s * x * m.w, m.y * w + s * y * m.w, m.w * w))
    };
    let of_piece = |shape: &Shape, piece: Segment| match next_to(piece).map(|p| shape.has(p)[1]) {
        [true, true] => INSIDE,
        [false, false] if shape.has(piece[0].middle(piece[1]))[0] => INSIDE,
        [false, false] => OUTSIDE,
        _ => BORDER,
    };
    let mut borders = [Vec::new(), Vec::new()];
    for piece in &pieces {
        let places = [0, 1].map(|k| of_piece(&shapes[k], *piece));
        set(places, '1');
        for p in next_to(*piece) {
            set(
                [0, 1].map(|k| if shapes[k].has(p)[1] { INSIDE } else { OUTSIDE }),
                '2',
            );
        }
        for k in [0, 1] {
            if places[k] == BORDER {
                borders[k].extend(piece);
            }
        }
    }
    let ends = [a, b].map(|g| {
        let mut ends = Vec::new();
        for part in parts(g) {
            if let Geometry::LineString(LineString(path)) = part {
                let of = |c: Coord<f64>| Exact::new(c.x as i128, c.y as i128, 1);
                ends.extend([of(path[0]), of(path[path.len() - 1])]);
            }
        }
        ends
    });
    for node in &nodes {
        let place = |k: usize| {
            let [low, high] = shapes[k].has(*node);
            let ends = ends[k].iter().filter(|end| *end == node).count();
            match (high, low) {
                (true, _) if borders[k].contains(node) => BORDER,
                (true, _) => INSIDE,
                _ if ends % 2 == 1 => BORDER,
                (_, true) => INSIDE,
                _ => OUTSIDE,
            }
        };
        set([place(0), place(1)], '0');
    }
    cells.iter().flatten().collect()
}

#[test]
fn random_matrices_equal_an_exact_calculation() {
    let crs = parse_wkt_literal("POINT(0 0)").unwrap().crs;
    let mut rng = StdRng::seed_from_u64(2874);
    for round in 0..4900 {
        let [a, mut b] = [round % 7, round / 7 % 7].map(|kind| random_geometry(&mut rng, kind));
        let segments: Vec<Segment> = Shape::new(&a).segments().copied().collect();
        if round % 2 == 0 && !segments.is_empty() {
            // One or two segments of the other operand.
            let count = rng.random_range(1..=2);
            let coord = |p: Exact| Coord {
                x: p.x as f64,
                y: p.y as f64,
            };
            b = (0..count)
                .map(|_| segments[rng.random_range(0..segments.len())])
                .map(|segment| LineString(segment.map(coord).to_vec()))
                .collect::<MultiLineString<f64>>()
                .into();
        }
        let matrix = exact_matrix(&a, &b);
        let [a, b] = [a, b].map(|geometry| GeoGeometry {
            crs: crs.clone(),
            geometry,
        });
        assert_matrix(&a, &b, &matrix);
    }
}
