//! Distances on the sphere between geometries in degrees of longitude and latitude.
//!
//! An edge is the arc of a great circle between its ends, the shorter way round. `geo` has
//! a closest point on such an arc too, but takes the direction at its end from the one at
//! its start, which is only right for a short edge.
//!
//! Points are unit vectors here. Differences between them are taken before anything else,
//! so that short edges keep their precision.

use geo::{Distance, Haversine};
use geo_types::{Coord, Geometry, LineString, Point, Polygon};

/// The radius of the sphere on which `Haversine` measures, in metres.
const RADIUS: f64 = 6_371_008.8;

type Vector = [f64; 3];

fn unit(c: Coord<f64>) -> Vector {
    let (sin_x, cos_x) = c.x.to_radians().sin_cos();
    let (sin_y, cos_y) = c.y.to_radians().sin_cos();
    [cos_y * cos_x, cos_y * sin_x, sin_y]
}

fn minus(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// An edge from `a` to `b`, which are not the same.
struct Arc {
    a: Vector,
    b: Vector,
    /// At a right angle to the plane of the arc.
    normal: Vector,
    /// The directions of the arc in its plane, from `a` and back from `b`.
    from_a: Vector,
    from_b: Vector,
}

impl Arc {
    fn new(a: Vector, b: Vector) -> Option<Arc> {
        // The same as `cross(a, b)`, but precise when they are close together.
        let normal = cross(a, minus(b, a));
        let length = dot(normal, normal).sqrt();
        (length > 0.0).then(|| {
            let normal = normal.map(|v| v / length);
            Arc {
                a,
                b,
                normal,
                from_a: cross(normal, a),
                from_b: cross(b, normal),
            }
        })
    }

    /// The sine and cosine of the angle between `q` and the arc, if the nearest point of
    /// the whole great circle is on the arc. Otherwise, one of its ends is nearest.
    fn angle(&self, q: Vector) -> Option<(f64, f64)> {
        let from_a = minus(q, self.a);
        (dot(from_a, self.from_a) > 0.0 && dot(minus(q, self.b), self.from_b) > 0.0).then(|| {
            let sine = dot(from_a, self.normal).abs();
            (sine, dot(q, self.a).hypot(dot(q, self.from_a)))
        })
    }

    /// Whether the two arcs cross, each between its ends.
    fn crosses(&self, other: &Arc) -> bool {
        let to_a = dot(minus(other.a, self.a), self.normal);
        let to_b = dot(minus(other.b, self.a), self.normal);
        // The circles meet in two opposite points. The signs also tell whether both arcs
        // go through the same one.
        (to_a < 0.0
            && to_b > 0.0
            && dot(minus(self.a, other.a), other.normal) > 0.0
            && dot(minus(self.b, other.a), other.normal) < 0.0)
            || (to_a > 0.0
                && to_b < 0.0
                && dot(minus(self.a, other.a), other.normal) < 0.0
                && dot(minus(self.b, other.a), other.normal) > 0.0)
    }
}

/// Calls `visit` with each point, line and ring of a geometry.
fn paths(g: &Geometry<f64>, visit: &mut impl FnMut(&[Coord<f64>])) {
    fn rings(p: &Polygon<f64>, visit: &mut impl FnMut(&[Coord<f64>])) {
        visit(&p.exterior().0);
        p.interiors()
            .iter()
            .for_each(|LineString(ring)| visit(ring));
    }
    match g {
        Geometry::Point(p) => visit(&[p.0]),
        Geometry::MultiPoint(points) => points.iter().for_each(|p| visit(&[p.0])),
        Geometry::Line(l) => visit(&[l.start, l.end]),
        Geometry::LineString(line) => visit(&line.0),
        Geometry::MultiLineString(lines) => lines.iter().for_each(|line| visit(&line.0)),
        Geometry::Polygon(p) => rings(p, visit),
        Geometry::MultiPolygon(polygons) => polygons.iter().for_each(|p| rings(p, visit)),
        Geometry::Rect(rect) => rings(&rect.to_polygon(), visit),
        Geometry::Triangle(triangle) => rings(&triangle.to_polygon(), visit),
        Geometry::GeometryCollection(parts) => parts.iter().for_each(|part| paths(part, visit)),
    }
}

/// The vertices and edges of a geometry.
#[derive(Default)]
struct Shape {
    vertices: Vec<(Point<f64>, Vector)>,
    arcs: Vec<Arc>,
}

impl Shape {
    fn new(g: &Geometry<f64>) -> Shape {
        let mut shape = Shape::default();
        paths(g, &mut |path| {
            let first = shape.vertices.len();
            shape
                .vertices
                .extend(path.iter().map(|c| (Point::from(*c), unit(*c))));
            let edges = shape.vertices[first..].windows(2);
            shape
                .arcs
                .extend(edges.filter_map(|ends| Arc::new(ends[0].1, ends[1].1)));
        });
        shape
    }
}

/// Metres between two points.
pub(crate) fn between(p: Point<f64>, q: Point<f64>) -> f64 {
    let metres = Haversine.distance(p, q);
    if metres.is_nan() {
        // Rounding took the formula out of the domain of its square root or arcsine.
        let (u, v) = (unit(p.0), unit(q.0));
        let normal = cross(u, v);
        return RADIUS * dot(normal, normal).sqrt().atan2(dot(u, v));
    }
    metres
}

/// Metres between two geometries that have no point in common in degrees, or `None` if one
/// of them is empty. The work is in proportion to the product of their vertex counts.
///
/// Two arcs that don't cross are nearest at an end of one of them.
pub(crate) fn distance(a: &Geometry<f64>, b: &Geometry<f64>) -> Option<f64> {
    if let (Geometry::Point(p), Geometry::Point(q)) = (a, b) {
        return Some(between(*p, *q));
    }
    let (a, b) = (Shape::new(a), Shape::new(b));
    if a.arcs
        .iter()
        .any(|arc| b.arcs.iter().any(|other| arc.crosses(other)))
    {
        return Some(0.0);
    }
    // Squares of straight distances through the sphere, which are in the same order.
    let mut nearest = f64::INFINITY;
    let mut ends = None;
    for (p, u) in &a.vertices {
        for (q, v) in &b.vertices {
            let apart = minus(*u, *v);
            let square = dot(apart, apart);
            if square < nearest {
                nearest = square;
                ends = Some((*p, *q));
            }
        }
    }
    let mut metres = ends.map(|(p, q)| between(p, q))?;
    for (shape, other) in [(&a, &b), (&b, &a)] {
        for (_, q) in &shape.vertices {
            for (sine, cosine) in other.arcs.iter().filter_map(|arc| arc.angle(*q)) {
                let square = 2.0 * sine * sine / (1.0 + cosine);
                if square < nearest {
                    nearest = square;
                    metres = RADIUS * sine.atan2(cosine);
                }
            }
        }
    }
    Some(metres)
}

/// The corners of a box in degrees around a geometry and around the arcs between its
/// vertices, or `None` if it is empty. It can be a little larger than necessary.
pub(crate) fn bounds(g: &Geometry<f64>) -> Option<([f64; 2], [f64; 2])> {
    let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    // The most degrees of longitude on one edge.
    let mut widest = 0.0_f64;
    let mut wraps = false;
    paths(g, &mut |path| {
        for c in path {
            low = [low[0].min(c.x), low[1].min(c.y)];
            high = [high[0].max(c.x), high[1].max(c.y)];
        }
        for edge in path.windows(2) {
            let width = (edge[1].x - edge[0].x).abs();
            wraps |= width > 180.0;
            widest = widest.max(if width > 180.0 { 360.0 - width } else { width });
        }
    });
    if low[0] > high[0] {
        return None;
    }
    if low[0] < -180.0 || low[1] < -90.0 || high[0] > 180.0 || high[1] > 90.0 {
        // The same place has another name inside the range.
        return Some((
            [low[0].min(-180.0), low[1].min(-90.0)],
            [high[0].max(180.0), high[1].max(90.0)],
        ));
    }
    if wraps {
        (low[0], high[0]) = (-180.0, 180.0);
    }
    // An arc between two points of the same latitude goes furthest towards the pole. The
    // highest point is then in the middle, at tan(latitude) / cos(half the width).
    let peak = |latitude: f64| {
        if latitude <= 0.0 || widest == 0.0 {
            return latitude;
        }
        if widest > 179.9 {
            return 90.0;
        }
        let tangent = latitude.to_radians().tan() / (widest / 2.0).to_radians().cos();
        tangent.atan().to_degrees().clamp(latitude, 90.0)
    };
    Some(([low[0], -peak(-low[1])], [high[0], peak(high[1])]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wkt::TryFromWkt;

    /// The box of a geometry, with its latitudes to three decimals.
    fn box_of(wkt: &str) -> [f64; 4] {
        let geometry: Geometry<f64> = Geometry::try_from_wkt_str(wkt).unwrap();
        let (low, high) = bounds(&geometry).unwrap();
        let short = |v: f64| (v * 1000.0).round() / 1000.0;
        [low[0], short(low[1]), high[0], short(high[1])]
    }

    #[test]
    fn a_box_holds_the_arcs_between_the_vertices() {
        for (wkt, expected) in [
            ("POINT(3 4)", [3.0, 4.0, 3.0, 4.0]),
            ("LINESTRING(3 -4,3 50)", [3.0, -4.0, 3.0, 50.0]),
            // atan(tan(50) / cos(10))
            ("LINESTRING(0 50,20 50)", [0.0, 50.0, 20.0, 50.431]),
            ("LINESTRING(20 -50,0 -50)", [0.0, -50.431, 20.0, -50.0]),
            ("LINESTRING(0 50,180 50)", [0.0, 50.0, 180.0, 90.0]),
            ("LINESTRING(-60 0,60 0)", [-60.0, 0.0, 60.0, 0.0]),
        ] {
            assert_eq!(box_of(wkt), expected, "{wkt}");
        }
        assert!(bounds(&Geometry::MultiPoint(geo_types::MultiPoint(vec![]))).is_none());
    }

    #[test]
    fn an_edge_over_the_date_line_is_in_the_box() {
        // Also if the number of such edges is even.
        for wkt in [
            "LINESTRING(170 50,-170 50)",
            "LINESTRING(170 50,-170 50,170 50)",
            "MULTILINESTRING((170 50,-170 50),(-170 50,-175 50))",
        ] {
            assert_eq!(box_of(wkt), [-180.0, 50.0, 180.0, 50.431], "{wkt}");
        }
    }

    #[test]
    fn a_box_out_of_range_holds_the_whole_range_on_that_side() {
        for (wkt, expected) in [
            ("POINT(-190 10)", [-190.0, -90.0, 180.0, 90.0]),
            ("POINT(190 10)", [-180.0, -90.0, 190.0, 90.0]),
            ("POINT(10 -95)", [-180.0, -95.0, 180.0, 90.0]),
            ("POINT(10 95)", [-180.0, -90.0, 180.0, 95.0]),
            ("POINT(-180 -90)", [-180.0, -90.0, -180.0, -90.0]),
            ("POINT(180 90)", [180.0, 90.0, 180.0, 90.0]),
        ] {
            assert_eq!(box_of(wkt), expected, "{wkt}");
        }
    }
}
