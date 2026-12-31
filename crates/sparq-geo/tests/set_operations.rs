//! `geof:intersection`, `union`, `difference` and `symDifference` on every combination of
//! geometry types: examples, and random shapes compared with an exact calculation.

use geo::{Area, Distance, Euclidean, HasDimensions, Validation};
use geo_types::{
    Coord, Geometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon,
};
use rand::prelude::*;
use sparq_geo::{geof, parse_wkt_literal, GeoError, GeoGeometry};
use std::cmp::Ordering;
use std::collections::HashSet;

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

/// Exact points, as `x / w` and `y / w` in lowest terms with a positive `w`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Exact {
    x: i128,
    y: i128,
    w: i128,
}

impl Exact {
    fn new(x: i128, y: i128, w: i128) -> Self {
        fn gcd(a: i128, b: i128) -> i128 {
            if b == 0 {
                a.abs()
            } else {
                gcd(b, a % b)
            }
        }
        let d = gcd(gcd(x, y), w) * w.signum();
        Exact {
            x: x / d,
            y: y / d,
            w: w / d,
        }
    }

    fn middle(self, other: Self) -> Self {
        let (p, q) = (self, other);
        Exact::new(p.x * q.w + q.x * p.w, p.y * q.w + q.y * p.w, 2 * p.w * q.w)
    }

    fn compare(&self, other: &Self) -> Ordering {
        let by_x = (self.x * other.w).cmp(&(other.x * self.w));
        by_x.then((self.y * other.w).cmp(&(other.y * self.w)))
    }

    fn geometry(self) -> Geometry<f64> {
        let [x, y] = [self.x, self.y].map(|v| v as f64 / self.w as f64);
        Geometry::Point(Point::new(x, y))
    }
}

type Segment = [Exact; 2];

/// Positive if `p` is on the left of the line.
fn side([a, b]: Segment, p: Exact) -> i128 {
    let term = |p: Exact, q: Exact, r: Exact| p.x * (q.y * r.w - q.w * r.y);
    term(a, b, p) + term(b, p, a) + term(p, a, b)
}

fn is_on(segment: Segment, p: Exact) -> bool {
    let [a, b] = segment;
    side(segment, p) == 0 && a.compare(&p) != b.compare(&p) || p == a || p == b
}

/// Where two segments with integer ends cross.
fn crossing(s: Segment, t: Segment) -> Option<Exact> {
    let [[a, b], [c, d]] = [s, t];
    let cross = |p: Exact, q: Exact, r: Exact, s: Exact| {
        (q.x - p.x) * (s.y - r.y) - (q.y - p.y) * (s.x - r.x)
    };
    let w = cross(a, b, c, d);
    (w != 0)
        .then(|| {
            let k = cross(a, c, c, d);
            Exact::new(a.x * w + k * (b.x - a.x), a.y * w + k * (b.y - a.y), w)
        })
        .filter(|p| is_on(s, *p) && is_on(t, *p))
}

#[derive(Default)]
struct Shape {
    points: Vec<Exact>,
    lines: Vec<Segment>,
    /// The edges of each polygon.
    surfaces: Vec<Vec<Segment>>,
}

impl Shape {
    fn new(g: &Geometry<f64>) -> Self {
        let exact = |c: Coord<f64>| Exact::new(c.x as i128, c.y as i128, 1);
        let segments = |line: &LineString<f64>| -> Vec<Segment> {
            line.lines()
                .map(|l| [exact(l.start), exact(l.end)])
                .collect()
        };
        let mut shape = Shape::default();
        for part in parts(g) {
            match part {
                Geometry::Point(p) => shape.points.push(exact(p.0)),
                Geometry::LineString(line) => shape.lines.extend(segments(&line)),
                Geometry::Polygon(p) => {
                    let rings = std::iter::once(p.exterior()).chain(p.interiors());
                    shape.surfaces.push(rings.flat_map(segments).collect());
                }
                other => unreachable!("{other:?}"),
            }
        }
        shape
    }

    fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.lines.iter().chain(self.surfaces.iter().flatten())
    }

    /// Whether `p` is in a point or a curve, and the same for a surface.
    fn has(&self, p: Exact) -> [bool; 2] {
        let is_left = |s: &&Segment| {
            let is_above = |v: Exact| v.y * p.w > p.y * v.w;
            is_above(s[0]) != is_above(s[1]) && (side(**s, p) > 0) == is_above(s[1])
        };
        let in_surface = |edges: &Vec<Segment>| {
            edges.iter().any(|s| is_on(*s, p)) || edges.iter().filter(is_left).count() % 2 == 1
        };
        [
            self.points.contains(&p) || self.lines.iter().any(|s| is_on(*s, p)),
            self.surfaces.iter().any(in_surface),
        ]
    }

    /// Whether `p` is inside a surface, and not on its boundary.
    fn has_inside(&self, p: Exact) -> bool {
        let is_border = |edges: &Vec<Segment>| edges.iter().any(|s| is_on(*s, p));
        self.has(p)[1] && !self.surfaces.iter().any(is_border)
    }
}

/// The points, line strings and polygons of a geometry.
fn parts(g: &Geometry<f64>) -> Vec<Geometry<f64>> {
    match g.clone() {
        Geometry::MultiPoint(g) => g.into_iter().map(Geometry::from).collect(),
        Geometry::MultiLineString(g) => g.into_iter().map(Geometry::from).collect(),
        Geometry::MultiPolygon(g) => g.into_iter().map(Geometry::from).collect(),
        Geometry::GeometryCollection(g) => g.iter().flat_map(parts).collect(),
        part => vec![part],
    }
}

/// A random valid geometry with small integer coordinates, so that vertices, edges and
/// crossings often fall together.
fn random_geometry(rng: &mut StdRng, kind: u32) -> Geometry<f64> {
    let count = rng.random_range(1..=3);
    let vertex = |rng: &mut StdRng| Coord {
        x: f64::from(rng.random_range(0..=5)),
        y: f64::from(rng.random_range(0..=5)),
    };
    let path = |rng: &mut StdRng, sizes: std::ops::RangeInclusive<usize>| {
        let size = rng.random_range(sizes);
        LineString((0..size).map(|_| vertex(rng)).collect())
    };
    let geometry: Geometry<f64> = match kind {
        0 => Point(path(rng, 1..=1).0[0]).into(),
        1 => path(rng, 1..=4)
            .into_points()
            .into_iter()
            .collect::<MultiPoint<f64>>()
            .into(),
        2 => path(rng, 2..=5).into(),
        3 => (0..count)
            .map(|_| path(rng, 2..=5))
            .collect::<MultiLineString<f64>>()
            .into(),
        4 => {
            let mut polygon = Polygon::new(path(rng, 3..=5), vec![]);
            if polygon.unsigned_area() == 0.0 {
                return random_geometry(rng, kind); // `is_valid` would accept it.
            }
            if rng.random_bool(0.3) {
                polygon.interiors_push(path(rng, 3..=3));
            }
            polygon.into()
        }
        5 => {
            let polygons = (0..count).map(|_| match random_geometry(rng, 4) {
                Geometry::Polygon(polygon) => polygon,
                other => unreachable!("{other:?}"),
            });
            polygons.collect::<MultiPolygon<f64>>().into()
        }
        _ => {
            let parts = (0..count).map(|_| {
                let kind = [0, 2, 4][rng.random_range(0..3)];
                random_geometry(rng, kind)
            });
            Geometry::GeometryCollection(parts.collect())
        }
    };
    if geometry.is_valid() {
        geometry
    } else {
        random_geometry(rng, kind)
    }
}

#[test]
fn random_set_operations_equal_an_exact_calculation() {
    const NEAR: f64 = 1e-6;
    let mut rng = StdRng::seed_from_u64(2874);
    for round in 0..4000 {
        let [a, b] = [round % 7, round / 7 % 7].map(|kind| random_geometry(&mut rng, kind));
        let (s, t) = (Shape::new(&a), Shape::new(&b));
        // All ends and crossings, and the middle of each segment between two of them.
        let segments: Vec<Segment> = s.segments().chain(t.segments()).copied().collect();
        let mut nodes: HashSet<Exact> = s.points.iter().chain(&t.points).copied().collect();
        nodes.extend(segments.iter().flatten());
        for (i, s) in segments.iter().enumerate() {
            nodes.extend(segments[..i].iter().filter_map(|t| crossing(*s, *t)));
        }
        let mut middles = HashSet::new();
        for s in &segments {
            let mut on: Vec<Exact> = nodes.iter().filter(|p| is_on(*s, **p)).copied().collect();
            on.sort_by(Exact::compare);
            middles.extend(on.windows(2).map(|p| p[0].middle(p[1])));
        }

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
