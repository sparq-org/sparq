//! Random geometries with small integer coordinates, and exact arithmetic on them.
#![allow(dead_code)] // Each test uses a part of it.

use geo::{Area, Validation};
use geo_types::{
    Coord, Geometry, LineString, MultiLineString, MultiPoint, MultiPolygon, Point, Polygon,
};
use rand::prelude::*;
use std::cmp::Ordering;
use std::collections::HashSet;

/// Exact points, as `x / w` and `y / w` in lowest terms with a positive `w`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Exact {
    pub x: i128,
    pub y: i128,
    pub w: i128,
}

impl Exact {
    pub fn new(x: i128, y: i128, w: i128) -> Self {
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

    pub fn middle(self, other: Self) -> Self {
        let (p, q) = (self, other);
        Exact::new(p.x * q.w + q.x * p.w, p.y * q.w + q.y * p.w, 2 * p.w * q.w)
    }

    pub fn compare(&self, other: &Self) -> Ordering {
        let by_x = (self.x * other.w).cmp(&(other.x * self.w));
        by_x.then((self.y * other.w).cmp(&(other.y * self.w)))
    }

    pub fn geometry(self) -> Geometry<f64> {
        let [x, y] = [self.x, self.y].map(|v| v as f64 / self.w as f64);
        Geometry::Point(Point::new(x, y))
    }
}

pub type Segment = [Exact; 2];

/// Positive if `p` is on the left of the line.
pub fn side([a, b]: Segment, p: Exact) -> i128 {
    let term = |p: Exact, q: Exact, r: Exact| p.x * (q.y * r.w - q.w * r.y);
    term(a, b, p) + term(b, p, a) + term(p, a, b)
}

pub fn is_on(segment: Segment, p: Exact) -> bool {
    let [a, b] = segment;
    side(segment, p) == 0 && a.compare(&p) != b.compare(&p) || p == a || p == b
}

/// Where two segments with integer ends cross.
pub fn crossing(s: Segment, t: Segment) -> Option<Exact> {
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
pub struct Shape {
    pub points: Vec<Exact>,
    pub lines: Vec<Segment>,
    /// The edges of each polygon.
    pub surfaces: Vec<Vec<Segment>>,
}

impl Shape {
    pub fn new(g: &Geometry<f64>) -> Self {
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

    pub fn segments(&self) -> impl Iterator<Item = &Segment> {
        self.lines.iter().chain(self.surfaces.iter().flatten())
    }

    /// Whether `p` is in a point or a curve, and the same for a surface.
    pub fn has(&self, p: Exact) -> [bool; 2] {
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
    pub fn has_inside(&self, p: Exact) -> bool {
        let is_border = |edges: &Vec<Segment>| edges.iter().any(|s| is_on(*s, p));
        self.has(p)[1] && !self.surfaces.iter().any(is_border)
    }
}

/// The points, line strings and polygons of a geometry.
pub fn parts(g: &Geometry<f64>) -> Vec<Geometry<f64>> {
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
pub fn random_geometry(rng: &mut StdRng, kind: u32) -> Geometry<f64> {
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

/// All ends and crossings of both shapes, and the pieces of the segments between them.
pub fn arrange(s: &Shape, t: &Shape) -> (HashSet<Exact>, HashSet<Segment>) {
    let segments: Vec<Segment> = s.segments().chain(t.segments()).copied().collect();
    let mut nodes: HashSet<Exact> = s.points.iter().chain(&t.points).copied().collect();
    nodes.extend(segments.iter().flatten());
    for (i, s) in segments.iter().enumerate() {
        nodes.extend(segments[..i].iter().filter_map(|t| crossing(*s, *t)));
    }
    let mut pieces = HashSet::new();
    for s in &segments {
        let mut on: Vec<Exact> = nodes.iter().filter(|p| is_on(*s, **p)).copied().collect();
        on.sort_by(Exact::compare);
        pieces.extend(on.windows(2).map(|p| [p[0], p[1]]));
    }
    (nodes, pieces)
}
