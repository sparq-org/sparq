//! The DE-9IM matrix of two geometries.
//!
//! `geo` computes it, except in two cases where its answer can be wrong. It rounds the
//! points where segments cross. So if two segments of one operand meet other than at an end
//! of both, and the other operand runs through the same place, it can take one point for
//! several. It also takes the parts of a collection one by one, although their surfaces can
//! overlap. [`exact`] computes these matrices without rounding.
//!
//! One case stays with `geo`: between two operands that do not touch themselves, it can miss
//! a crossing that is closer to the end of a segment than the last digit of a coordinate.

use crate::crossings::{
    any_through, check_relation_of, self_crossings, too_complex, touching_pairs, Operand,
};
use crate::GeoError;
use geo::kernels::{Kernel, RobustKernel};
use geo::relate::IntersectionMatrix;
use geo::{BoundingRect, Intersects, Orientation, PreparedGeometry, Relate, Winding};
use geo_types::{Coord, Geometry, Line, LineString, Polygon, Rect};
use rstar::{RTree, RTreeObject, AABB};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::str::FromStr;

/// The most edges that may be visited to find which surfaces the pieces of the operands
/// are in.
const MAX_VISITS: usize = 200_000_000;

/// A geometry with the parts of its relations that do not depend on the other operand.
///
/// `geo` builds a topology graph of both operands for each relation, with an R*-tree of
/// the edges and the nodes where they cross. With a large constant operand that is most
/// of the work of a row. This keeps the graph, with an own copy of the geometry, so that it
/// can stay in a cache.
pub(crate) struct Prepared {
    geometry: PreparedGeometry<'static, Geometry<f64>, f64>,
    operand: Operand,
    /// See [`crossings`].
    crossings: Vec<Rect<f64>>,
    ends_cancel: bool,
}

#[cfg(any(feature = "engine", feature = "topology_index"))]
impl Prepared {
    /// It is an error if the geometry is too complex for that.
    pub(crate) fn new(g: &Geometry<f64>) -> Result<Self, GeoError> {
        let operand = crate::crossings::check_prepared(g)?;
        Ok(Self {
            geometry: PreparedGeometry::from(g.clone()),
            operand,
            crossings: crossings(g, None)?,
            ends_cancel: ends_cancel(g),
        })
    }
}

/// An operand, with its prepared form if there is one.
pub(crate) type Side<'a> = (&'a Geometry<f64>, Option<&'a Prepared>);

/// The matrix of `a` and `b`.
pub(crate) fn matrix(a: Side<'_>, b: Side<'_>) -> Result<IntersectionMatrix, GeoError> {
    let is_collection = |g: &Geometry<f64>| matches!(g, Geometry::GeometryCollection(_));
    let boxes_meet = || match (a.0.bounding_rect(), b.0.bounding_rect()) {
        (Some(p), Some(q)) => p.intersects(&q),
        _ => false,
    };
    if (is_collection(a.0) || is_collection(b.0)) && boxes_meet() {
        if let Some(result) = exact(a.0, b.0)? {
            return Ok(result);
        }
    }
    let [of_a, of_b] = [a, b].map(|(g, prepared)| (g, prepared.map(|p| &p.operand)));
    check_relation_of(of_a, of_b)?;
    let result = match (a.1, b.1) {
        (Some(p), Some(q)) => p.geometry.relate(&q.geometry),
        (Some(p), None) => p.geometry.relate(b.0),
        (None, Some(q)) => a.0.relate(&q.geometry),
        (None, None) => a.0.relate(b.0),
    };
    let is_wrong = if result.is_disjoint() {
        let ends_cancel =
            |(g, prepared): Side<'_>| prepared.map_or_else(|| ends_cancel(g), |p| p.ends_cancel);
        ends_cancel(a) || ends_cancel(b)
    } else {
        meets_a_crossing(a, b)? || meets_a_crossing(b, a)?
    };
    let exact = if is_wrong { exact(a.0, b.0)? } else { None };
    Ok(exact.unwrap_or(result))
}

/// Whether `b` runs through one of the [`crossings`] of `a`.
fn meets_a_crossing((a, prepared): Side<'_>, b: Side<'_>) -> Result<bool, GeoError> {
    let of_a;
    let places = match prepared {
        Some(p) => &p.crossings,
        None => {
            of_a = crossings(a, b.0.bounding_rect())?;
            &of_a
        }
    };
    if places.is_empty() {
        return Ok(false);
    }
    let of_b;
    let lines = match b.1 {
        Some(p) => &p.operand.lines,
        None => {
            of_b = Operand::new(b.0).lines;
            &of_b
        }
    };
    any_through(places, lines)
}

/// The places in `within`, or all, where `geo` can be wrong about `g`: where two segments
/// meet other than at an end of both, and lines without a length.
fn crossings(g: &Geometry<f64>, within: Option<Rect<f64>>) -> Result<Vec<Rect<f64>>, GeoError> {
    // One ring does not meet itself.
    let is_ring = |p: &Polygon<f64>| p.interiors().is_empty();
    match g {
        Geometry::Point(_) | Geometry::MultiPoint(_) => return Ok(Vec::new()),
        Geometry::Polygon(p) if is_ring(p) => return Ok(Vec::new()),
        Geometry::MultiPolygon(p) if p.0.len() == 1 && is_ring(&p.0[0]) => return Ok(Vec::new()),
        _ => {}
    }
    let mut segments = Operand::new(g).lines;
    if let Some(within) = within {
        segments.retain(|l| l.bounding_rect().intersects(&within));
    }
    let mut places = self_crossings(&segments)?;
    if let Geometry::MultiLineString(lines) = g {
        places.extend(lines.iter().filter_map(|line| {
            let first = *line.0.first()?;
            let is_point = line.0.iter().all(|c| *c == first);
            is_point.then(|| Rect::new(first, first))
        }));
    }
    Ok(places)
}

/// Whether the lines of `g` have no boundary, although some are not closed: an even number
/// of them ends at each point. `geo` does not see that if the operands are disjoint.
fn ends_cancel(g: &Geometry<f64>) -> bool {
    if !matches!(
        g,
        Geometry::MultiLineString(_) | Geometry::GeometryCollection(_)
    ) {
        return false;
    }
    let mut parts = Parts::default();
    parts.add(0, g);
    let mut ends: Vec<_> = parts.ends.iter().map(|(c, _)| key(*c)).collect();
    ends.sort_unstable();
    let mut same = ends.chunk_by(|a, b| a == b);
    parts.polygons == 0 && !ends.is_empty() && same.all(|ends| ends.len() % 2 == 0)
}

/// Equal for equal points, also if one has a negative zero.
fn key(c: Coord<f64>) -> [u64; 2] {
    [c.x, c.y].map(|v| (v + 0.0).to_bits())
}

/// On which side of the line through `l` the point `c` is.
fn side(l: Line<f64>, c: Coord<f64>) -> Orientation {
    RobustKernel::orient2d(l.start, l.end, c)
}

/// A number as a sum of `f64` values that do not overlap, the largest one last.
struct Sum(Vec<f64>);

impl Sum {
    /// `a + b` without rounding.
    fn of(a: f64, b: f64) -> Self {
        let mut sum = Sum(Vec::with_capacity(2));
        sum.add(a);
        sum.add(b);
        sum
    }

    fn abs(mut self) -> Self {
        let sign = self.sign();
        self.0.iter_mut().for_each(|part| *part *= sign);
        self
    }

    fn add(&mut self, value: f64) {
        let mut rest = value;
        self.0.retain_mut(|part| {
            let sum = rest + *part;
            let of_part = sum - rest;
            *part = (rest - (sum - of_part)) + (*part - of_part);
            rest = sum;
            *part != 0.0
        });
        if rest != 0.0 {
            self.0.push(rest);
        }
    }

    /// Adds `sign * a * b`.
    fn add_product(&mut self, sign: f64, a: &Sum, b: &Sum) {
        for p in &a.0 {
            for q in &b.0 {
                let product = p * q;
                self.add(sign * p.mul_add(*q, -product));
                self.add(sign * product);
            }
        }
    }

    fn rounded(&self) -> f64 {
        self.0.last().copied().unwrap_or(0.0)
    }

    fn sign(&self) -> f64 {
        self.0.last().map_or(0.0, |last| last.signum())
    }

    /// Twice the area of the triangle of `l` and `c`, negative if `c` is on the right.
    fn signed_area(l: Line<f64>, c: Coord<f64>) -> Self {
        let mut area = Sum(Vec::new());
        let of = |a: f64, b: f64| Sum::of(a, -b);
        area.add_product(1.0, &of(l.start.x, c.x), &of(l.end.y, c.y));
        area.add_product(-1.0, &of(l.start.y, c.y), &of(l.end.x, c.x));
        area
    }

    /// Twice the area of the triangle of `l` and `c`.
    fn area(l: Line<f64>, c: Coord<f64>) -> Self {
        Sum::signed_area(l, c).abs()
    }
}

/// [`Sum::area`] rounded, and the most by which it can be wrong.
fn rounded_area(l: Line<f64>, c: Coord<f64>) -> (f64, f64) {
    let left = (l.start.x - c.x) * (l.end.y - c.y);
    let right = (l.start.y - c.y) * (l.end.x - c.x);
    ((left - right).abs(), (left.abs() + right.abs()) * 1e-15)
}

/// A place on a segment: a vertex, or where it crosses another segment.
#[derive(Clone, Copy)]
enum Place {
    Vertex(Coord<f64>),
    /// The other segment, and the [`rounded_area`] of it with both ends of this one.
    Crossing(Line<f64>, [(f64, f64); 2]),
}

impl Place {
    /// The weights of the start and the end of `on` whose mean is this place.
    fn weights(&self, on: Line<f64>) -> [Sum; 2] {
        match self {
            Place::Vertex(c) => {
                let d = on.delta();
                if d.x.abs() > d.y.abs() {
                    [Sum::of(on.end.x, -c.x), Sum::of(c.x, -on.start.x)].map(Sum::abs)
                } else {
                    [Sum::of(on.end.y, -c.y), Sum::of(c.y, -on.start.y)].map(Sum::abs)
                }
            }
            // The areas are in proportion to the distances from both ends.
            Place::Crossing(other, _) => [on.end, on.start].map(|c| Sum::area(*other, c)),
        }
    }
}

/// A point on a segment, without rounding: the mean of the ends of `on` with these weights.
struct Spot {
    on: Line<f64>,
    weights: [Sum; 2],
}

impl Spot {
    /// A point between two places on `on`: the middle, up to a relative error of `1e-15`.
    fn between(on: Line<f64>, a: &Place, b: &Place) -> Self {
        let mut weights = [(); 2].map(|()| Sum(Vec::new()));
        for place in [a, b] {
            let of_place = place.weights(on);
            let whole: f64 = of_place.iter().map(Sum::rounded).sum();
            for (sum, weight) in weights.iter_mut().zip(&of_place) {
                sum.add_product(1.0, &Sum::of(1.0 / whole, 0.0), weight);
            }
        }
        Spot { on, weights }
    }

    /// Whether the mean of `of`, a linear function of the coordinates, is above zero here.
    fn is_positive(&self, of: impl Fn(Coord<f64>) -> Sum) -> bool {
        let mut mean = Sum(Vec::new());
        mean.add_product(1.0, &self.weights[0], &of(self.on.start));
        mean.add_product(1.0, &self.weights[1], &of(self.on.end));
        mean.sign() > 0.0
    }

    /// Whether a ray from here to the right crosses `edge`, which does not contain it.
    fn is_left_of(&self, edge: Line<f64>) -> bool {
        let is_below = |v: Coord<f64>| self.is_positive(|c| Sum::of(v.y, -c.y));
        let is_upward = is_below(edge.end);
        is_below(edge.start) != is_upward
            && self.is_positive(|c| Sum::signed_area(edge, c)) == is_upward
    }
}

/// Which of two places on `on` comes first, or `Equal` if they are one point.
fn order(on: Line<f64>, a: &Place, b: &Place) -> Ordering {
    match (a, b) {
        (Place::Vertex(p), Place::Vertex(q)) => {
            let d = on.delta();
            let (from, to, forward) = if d.x.abs() > d.y.abs() {
                (p.x, q.x, d.x > 0.0)
            } else {
                (p.y, q.y, d.y > 0.0)
            };
            let order = from.partial_cmp(&to).unwrap_or(Ordering::Equal);
            if forward {
                order
            } else {
                order.reverse()
            }
        }
        (Place::Vertex(p), Place::Crossing(other, _)) => match side(*other, *p) {
            Orientation::Collinear => Ordering::Equal,
            s if s == side(*other, on.start) => Ordering::Less,
            _ => Ordering::Greater,
        },
        (Place::Crossing(..), Place::Vertex(_)) => order(on, b, a).reverse(),
        (Place::Crossing(l, [a0, a1]), Place::Crossing(m, [b0, b1])) => {
            // The areas are in proportion to the distances from both ends.
            let (p, q) = (a0.0 * b1.0, b0.0 * a1.0);
            let error = |r: (f64, f64), s: (f64, f64)| r.0 * s.1 + r.1 * s.0 + r.1 * s.1;
            if (p - q).abs() > 1.01 * (error(*a0, *b1) + error(*b0, *a1)) {
                return p.total_cmp(&q);
            }
            order_of_crossings(on, *l, *m)
        }
    }
}

/// [`order`] of the places where `l` and `m` cross `on`, without rounding.
fn order_of_crossings(on: Line<f64>, l: Line<f64>, m: Line<f64>) -> Ordering {
    let mut difference = Sum(Vec::new());
    difference.add_product(1.0, &Sum::area(l, on.start), &Sum::area(m, on.end));
    difference.add_product(-1.0, &Sum::area(m, on.start), &Sum::area(l, on.end));
    difference.sign().total_cmp(&0.0)
}

/// A segment of an operand, and the polygon that it bounds, with whether the inside is on
/// its left.
struct Segment {
    line: Line<f64>,
    operand: usize,
    ring: Option<(usize, bool)>,
}

/// The parts of both operands.
#[derive(Default)]
struct Parts {
    segments: Vec<Segment>,
    /// The points, and the ends of the lines that are not closed, with their operands.
    points: Vec<(Coord<f64>, usize)>,
    ends: Vec<(Coord<f64>, usize)>,
    polygons: usize,
}

impl Parts {
    fn add(&mut self, operand: usize, g: &Geometry<f64>) {
        match g {
            Geometry::Point(p) => self.points.push((p.0, operand)),
            Geometry::MultiPoint(all) => self.points.extend(all.iter().map(|p| (p.0, operand))),
            Geometry::Line(l) => self.path(operand, &LineString::from(*l), None),
            Geometry::LineString(line) => self.path(operand, line, None),
            Geometry::MultiLineString(lines) => {
                lines.iter().for_each(|line| self.path(operand, line, None))
            }
            Geometry::Polygon(p) => self.polygon(operand, p),
            Geometry::MultiPolygon(all) => all.iter().for_each(|p| self.polygon(operand, p)),
            Geometry::GeometryCollection(parts) => parts.iter().for_each(|g| self.add(operand, g)),
            Geometry::Rect(rect) => self.polygon(operand, &rect.to_polygon()),
            Geometry::Triangle(triangle) => self.polygon(operand, &triangle.to_polygon()),
        }
    }

    fn polygon(&mut self, operand: usize, p: &Polygon<f64>) {
        let polygon = self.polygons;
        self.polygons += 1;
        let holes = p.interiors().iter().map(|ring| (ring, false));
        for (ring, is_shell) in std::iter::once((p.exterior(), true)).chain(holes) {
            // A ring without an area counts as a line.
            let inside = ring.winding_order().map(|_| ring.is_ccw() == is_shell);
            self.path(operand, ring, inside.map(|left| (polygon, left)));
        }
    }

    fn path(&mut self, operand: usize, path: &LineString<f64>, ring: Option<(usize, bool)>) {
        let (Some(first), Some(last)) = (path.0.first(), path.0.last()) else {
            return;
        };
        let before = self.segments.len();
        let lines = path.lines().filter(|l| l.start != l.end);
        self.segments.extend(lines.map(|line| Segment {
            line,
            operand,
            ring,
        }));
        if self.segments.len() == before {
            self.points.push((*first, operand));
        } else if first != last {
            self.ends.extend([(*first, operand), (*last, operand)]);
        }
    }

    /// Whether the products of four differences of coordinates are exact.
    fn is_in_range(&self) -> bool {
        let of_segments = self
            .segments
            .iter()
            .flat_map(|s| [s.line.start, s.line.end]);
        of_segments
            .chain(self.points.iter().map(|p| p.0))
            .flat_map(|c| [c.x, c.y])
            .all(|v| v == 0.0 || (1e-50..=1e50).contains(&v.abs()))
    }
}

/// The points where segments start, end or meet. Several numbers can stand for one point.
#[derive(Default)]
struct Nodes {
    vertices: HashMap<[u64; 2], usize>,
    /// The rounded coordinates, and how far away the node can be.
    coords: Vec<(Coord<f64>, f64)>,
    same: Vec<usize>,
}

impl Nodes {
    fn add(&mut self, c: Coord<f64>, error: f64) -> usize {
        self.coords.push((c, error));
        self.same.push(self.same.len());
        self.same.len() - 1
    }

    fn vertex(&mut self, c: Coord<f64>) -> usize {
        if let Some(node) = self.vertices.get(&key(c)) {
            return *node;
        }
        let node = self.add(c, 0.0);
        self.vertices.insert(key(c), node);
        node
    }

    fn find(&mut self, mut node: usize) -> usize {
        while self.same[node] != node {
            self.same[node] = self.same[self.same[node]];
            node = self.same[node];
        }
        node
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        // The lower number is a vertex, if there is one, and has the exact coordinates.
        self.same[a.max(b)] = a.min(b);
    }
}

/// An edge of a polygon.
struct Edge {
    line: Line<f64>,
    polygon: usize,
}

impl RTreeObject for Edge {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(self.line.start.into(), self.line.end.into())
    }
}

/// More than the error of a sum of coordinates of `a` and `b`.
fn rounding(a: Coord<f64>, b: Coord<f64>) -> f64 {
    let size = |c: Coord<f64>| c.x.abs().max(c.y.abs());
    2e-15 * size(a).max(size(b))
}

/// The polygons of one operand.
struct Surfaces(RTree<Edge>);

impl Surfaces {
    fn new(segments: &[Segment], operand: usize) -> Self {
        let of_operand = segments.iter().filter(|s| s.operand == operand);
        let edge = |s: &Segment| {
            let (polygon, _) = s.ring?;
            Some(Edge {
                line: s.line,
                polygon,
            })
        };
        Surfaces(RTree::bulk_load(of_operand.filter_map(edge).collect()))
    }

    /// Whether a point is inside one of the polygons that are not in `except`. It is at most
    /// `margin` away from `c`, and equal to `spot`.
    fn contain(
        &self,
        (c, margin): (Coord<f64>, f64),
        spot: impl Fn() -> Spot,
        except: impl Fn(usize) -> bool,
        visits: &mut usize,
    ) -> Result<bool, GeoError> {
        // A point is inside if a ray from it crosses an odd number of edges.
        let ray = AABB::from_corners([c.x - margin, c.y - margin], [f64::INFINITY, c.y + margin]);
        let mut crossed = Vec::new();
        let mut is_near = false;
        for Edge { line, polygon } in self.0.locate_in_envelope_intersecting(ray) {
            *visits += 1;
            // Then `c` can be on the other side.
            is_near = is_within(*line, c, margin) && !except(*polygon);
            if is_near {
                break;
            }
            let is_upward = line.end.y > c.y;
            let left = if is_upward {
                Orientation::CounterClockwise
            } else {
                Orientation::Clockwise
            };
            if (line.start.y > c.y) != is_upward && side(*line, c) == left {
                crossed.push(*polygon);
            }
        }
        if is_near {
            let spot = spot();
            let edges = self.0.locate_in_envelope_intersecting(ray);
            let is_crossed = |edge: &&Edge| {
                *visits += 1;
                spot.is_left_of(edge.line)
            };
            crossed = edges.filter(is_crossed).map(|e| e.polygon).collect();
        }
        if *visits > MAX_VISITS {
            return Err(too_complex());
        }
        crossed.sort_unstable();
        let is_in = |same: &[usize]| same.len() % 2 == 1 && !except(same[0]);
        Ok(crossed.chunk_by(|a, b| a == b).any(is_in))
    }
}

/// Whether `l` can be at most `margin` away from `c`. True for some that are further away.
fn is_within(l: Line<f64>, c: Coord<f64>, margin: f64) -> bool {
    let d = l.delta();
    let (area, error) = rounded_area(l, c);
    margin > 0.0
        && l.start.x.min(l.end.x) <= c.x + margin
        && area - error <= 1.01 * margin * (d.x.abs() + d.y.abs())
}

/// Where a point or a piece of a segment is in an operand.
const INSIDE: usize = 0;
const BORDER: usize = 1;
const OUTSIDE: usize = 2;

/// What an operand has at a node.
#[derive(Clone, Copy, Default)]
struct At {
    in_surface: bool,
    on_border: bool,
    /// It has a point or a line there, and an odd number of lines end there.
    on_line: bool,
    is_end: bool,
}

impl At {
    fn place(self) -> usize {
        if self.on_border {
            BORDER
        } else if self.in_surface {
            INSIDE
        } else if self.is_end {
            BORDER
        } else if self.on_line {
            INSIDE
        } else {
            OUTSIDE
        }
    }
}

/// The matrix without rounding, or `None` if the coordinates are too large or too small
/// for that.
///
/// It cuts all segments where they meet. The pieces do not cross, so each is in one place
/// in either operand, and so are the areas on both of its sides. Every area is next to a
/// piece. The place of a node follows from the pieces that end there.
fn exact(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<Option<IntersectionMatrix>, GeoError> {
    let mut parts = Parts::default();
    parts.add(0, a);
    parts.add(1, b);
    if !parts.is_in_range() {
        return Ok(None);
    }
    let Parts {
        segments,
        points,
        ends,
        ..
    } = parts;
    let mut nodes = Nodes::default();
    let ends_of: Vec<_> = segments
        .iter()
        .map(|s| [nodes.vertex(s.line.start), nodes.vertex(s.line.end)])
        .collect();
    let points: Vec<_> = points.iter().map(|(c, k)| (nodes.vertex(*c), *k)).collect();

    let mut lines: Vec<_> = segments.iter().map(|s| s.line).collect();
    // Points come last, as segments without a length.
    lines.extend(
        points
            .iter()
            .map(|(n, _)| Line::new(nodes.coords[*n].0, nodes.coords[*n].0)),
    );
    let mut places: Vec<Vec<(Place, usize)>> = vec![Vec::new(); segments.len()];
    touching_pairs(&lines, |i, j| {
        let mut found = false;
        // Where an end of one segment is on the other.
        let mut at = [Orientation::Collinear; 4];
        for (k, (on, from)) in [(i, j), (j, i)].into_iter().enumerate() {
            if on >= segments.len() {
                continue;
            }
            let Line { start, end } = lines[from];
            for (m, c) in [start, end].into_iter().enumerate() {
                at[2 * k + m] = side(lines[on], c);
                let is_end = c == lines[on].start || c == lines[on].end;
                if at[2 * k + m] == Orientation::Collinear
                    && !is_end
                    && lines[on].bounding_rect().intersects(&c)
                {
                    let node = nodes.vertex(c);
                    places[on].push((Place::Vertex(c), node));
                    found = true;
                }
            }
        }
        let is_proper = at[0] != at[1] && at[2] != at[3] && !at.contains(&Orientation::Collinear);
        if is_proper {
            let (p, q) = (lines[i], lines[j]);
            let areas = |of: Line<f64>, on: Line<f64>| {
                [rounded_area(of, on.start), rounded_area(of, on.end)]
            };
            let (of_q, of_p) = (areas(q, p), areas(p, q));
            let whole = of_q[0].0 + of_q[1].0;
            let error = (of_q[0].1 + of_q[1].1) / whole;
            let (share, error) = if error < 0.1 {
                (of_q[0].0 / whole, 2.0 * error)
            } else {
                (0.5, 1.0)
            };
            let d = p.delta();
            let c = p.start + d * share;
            let node = nodes.add(c, error * (d.x.abs() + d.y.abs()) + rounding(c, p.start));
            places[i].push((Place::Crossing(q, of_q), node));
            places[j].push((Place::Crossing(p, of_p), node));
        }
        found || is_proper
    })?;
    for (on, places) in lines.iter().zip(&mut places) {
        places.sort_by(|a, b| order(*on, &a.0, &b.0));
        for pair in places.windows(2) {
            if order(*on, &pair[0].0, &pair[1].0) == Ordering::Equal {
                nodes.join(pair[0].1, pair[1].1);
            }
        }
    }

    // The pieces, each with its ends in ascending order, its segment, whether that runs the
    // other way, and which piece of the segment it is.
    let mut pieces = Vec::new();
    for (i, places) in places.iter().enumerate() {
        let [start, end] = ends_of[i];
        let mut from = nodes.find(start);
        for (k, node) in places.iter().map(|p| p.1).chain([end]).enumerate() {
            let to = nodes.find(node);
            if from != to {
                pieces.push((from.min(to), from.max(to), i, from > to, k));
            }
            from = to;
        }
    }
    pieces.sort_unstable();

    let surfaces = [0, 1].map(|operand| Surfaces::new(&segments, operand));
    let mut visits = 0;
    let mut cells = [[None; 3]; 3];
    cells[OUTSIDE][OUTSIDE] = Some(2);
    let mut set = |place: [usize; 2], dimension: u32| {
        let cell = &mut cells[place[0]][place[1]];
        *cell = (*cell).max(Some(dimension));
    };
    let mut at = vec![[At::default(); 2]; nodes.coords.len()];
    let mut has_piece = vec![false; at.len()];
    for same in pieces.chunk_by(|p, q| (p.0, p.1) == (q.0, q.1)) {
        let (from, to, i, _, k) = same[0];
        let [(p, p_error), (q, q_error)] = [from, to].map(|node| nodes.coords[node]);
        let middle = (p + q) / 2.0;
        let middle = (middle, p_error.max(q_error) + rounding(p, q));
        let spot = || {
            let on = segments[i].line;
            let start = Place::Vertex(on.start);
            let end = Place::Vertex(on.end);
            let from = k.checked_sub(1).map_or(&start, |k| &places[i][k].0);
            Spot::between(on, from, places[i].get(k).map_or(&end, |p| &p.0))
        };
        let mut place = [OUTSIDE; 2];
        let mut sides = [[false; 2]; 2];
        for operand in [0, 1] {
            let of_operand = || {
                let of = same.iter().map(|p| (&segments[p.2], p.3));
                of.filter(|(s, _)| s.operand == operand)
            };
            let rings = || of_operand().filter_map(|(s, reversed)| Some((s.ring?, reversed)));
            let is_ring = |polygon| rings().any(|((p, _), _)| p == polygon);
            let [left, right] = &mut sides[operand];
            if surfaces[operand].contain(middle, spot, is_ring, &mut visits)? {
                (*left, *right) = (true, true);
            }
            for ((_, inside_is_left), reversed) in rings() {
                if inside_is_left == reversed {
                    *right = true;
                } else {
                    *left = true;
                }
            }
            let has_line = of_operand().any(|(s, _)| s.ring.is_none());
            place[operand] = match (*left, *right) {
                (true, true) => INSIDE,
                (false, false) if has_line => INSIDE,
                (false, false) => OUTSIDE,
                _ => BORDER,
            };
            for node in [from, to] {
                has_piece[node] = true;
                let at = &mut at[node][operand];
                at.on_border |= *left != *right;
                at.in_surface |= *left && *right;
                at.on_line |= has_line;
            }
        }
        set(place, 1);
        for i in [0, 1] {
            let place = |operand: usize| if sides[operand][i] { INSIDE } else { OUTSIDE };
            set([place(0), place(1)], 2);
        }
    }
    for (node, operand) in points {
        let node = nodes.find(node);
        at[node][operand].on_line = true;
        if !std::mem::replace(&mut has_piece[node], true) {
            let (c, _) = nodes.coords[node];
            let spot = || unreachable!("a vertex is not rounded");
            for operand in [0, 1] {
                at[node][operand].in_surface =
                    surfaces[operand].contain((c, 0.0), spot, |_| false, &mut visits)?;
            }
        }
    }
    for (c, operand) in ends {
        let node = nodes.vertex(c);
        let is_end = &mut at[nodes.find(node)][operand].is_end;
        *is_end = !*is_end;
    }
    for (node, at) in at.iter().enumerate() {
        if has_piece[node] {
            set(at.map(At::place), 0);
        }
    }
    let cell = |d: Option<u32>| d.map_or('F', |d| char::from(b'0' + d as u8));
    let text: String = cells.into_iter().flatten().map(cell).collect();
    Ok(Some(
        IntersectionMatrix::from_str(&text).expect("nine valid cells"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo::MapCoords;
    use geo_types::{MultiPoint, Point};

    /// Pseudo-random whole numbers below `2^bits`, with a sign.
    fn numbers(bits: u32) -> impl FnMut() -> i64 {
        let mut state = 2874_u64;
        move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state as i64) >> (63 - bits)
        }
    }

    fn total(sum: &Sum) -> i128 {
        assert!(sum.0.windows(2).all(|p| p[0].abs() < p[1].abs()));
        sum.0.iter().map(|part| *part as i128).sum()
    }

    /// Twice the area, with a sign.
    fn whole_area([a, b, c]: [[i64; 2]; 3]) -> i128 {
        let by = |p: i64, q: i64| i128::from(p) - i128::from(q);
        by(a[0], c[0]) * by(b[1], c[1]) - by(a[1], c[1]) * by(b[0], c[0])
    }

    fn coord([x, y]: [i64; 2]) -> Coord<f64> {
        coord_of(x as f64, y as f64)
    }

    fn coord_of(x: f64, y: f64) -> Coord<f64> {
        Coord { x, y }
    }

    #[test]
    fn areas_are_exact() {
        let mut number = numbers(53);
        for i in 0..2000 {
            let [a, b, mut c] = [(); 3].map(|()| [number(), number()]);
            if i % 2 == 0 {
                // Almost on the line, so that the rounded area has no right digit.
                let half = |k: usize| a[k] + (b[k] - a[k]) / 2;
                c = [half(0), half(1)];
            }
            let (line, point) = (Line::new(coord(a), coord(b)), coord(c));
            let area = whole_area([a, b, c]);
            assert_eq!(total(&Sum::area(line, point)), area.abs());
            let (rounded, error) = rounded_area(line, point);
            assert!((rounded - area.abs() as f64).abs() <= error);
            assert!(error < 1e18, "{error}"); // The products are below 2^108.
        }
    }

    #[test]
    fn products_are_exact() {
        let mut number = numbers(30);
        for _ in 0..2000 {
            let sums = [(); 4].map(|()| {
                let (a, b) = (number(), number());
                let sum = Sum::of(a as f64 * 2f64.powi(30), b as f64);
                (sum, i128::from(a) * (1 << 30) + i128::from(b))
            });
            let [(a, p), (b, q), (c, r), (d, s)] = sums;
            let mut sum = Sum(Vec::new());
            sum.add_product(1.0, &a, &b);
            sum.add_product(-1.0, &c, &d);
            assert_eq!(total(&sum), p * q - r * s);
            assert_eq!(sum.sign() as i128, (p * q - r * s).signum());
            // Equal parts cancel out.
            sum.add_product(-1.0, &a, &b);
            sum.add_product(1.0, &d, &c);
            assert_eq!(sum.sign(), 0.0);
        }
    }

    /// Two lines that cross a third at almost the same place, in both orders.
    #[test]
    fn crossings_have_an_exact_order() {
        let mut number = numbers(52);
        let mut unit = || number() as f64 / 2f64.powi(52);
        let mut orders = HashMap::new();
        for _ in 0..5000 {
            let on = Line::new((-1.0 - unit().abs(), unit()), (1.0 + unit().abs(), unit()));
            let l = Line::new((unit() * 0.5, 2.0), (unit() * 0.5, -2.0));
            let near = |c: Coord<f64>, by: f64| Coord {
                x: c.x + by * 1e-16,
                ..c
            };
            let m = Line::new(near(l.start, unit()), near(l.end, unit()));
            let of = |l: Line<f64>| {
                Place::Crossing(l, [rounded_area(l, on.start), rounded_area(l, on.end)])
            };
            let expected = order_of_crossings(on, l, m);
            assert_eq!(order(on, &of(l), &of(m)), expected);
            assert_eq!(order(on, &of(m), &of(l)), expected.reverse());
            *orders.entry(expected).or_insert(0) += 1;
        }
        assert!(orders[&Ordering::Less] > 100 && orders[&Ordering::Greater] > 100);
    }

    #[test]
    fn extreme_coordinates_have_no_exact_matrix() {
        let line = |v: f64| Geometry::from(Line::new((0.0, 0.0), (1.0, v)));
        for v in [1e-50, 1e50] {
            assert!(exact(&line(v), &line(1.0)).unwrap().is_some());
        }
        for v in [1e-51, 1e51, f64::INFINITY, f64::NAN] {
            assert!(exact(&line(v), &line(1.0)).unwrap().is_none());
            assert!(exact(&Point::new(v, 0.0).into(), &line(1.0))
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn both_zeros_are_one_number() {
        let line = |x: f64| Geometry::from(Line::new((x, 0.0), (1.0, 1.0)));
        let matrix = exact(&line(0.0), &line(-0.0)).unwrap().unwrap();
        assert!(matrix.is_equal_topo());
    }

    /// A random geometry with small whole coordinates, in which each polygon is a triangle.
    fn random_shape(number: &mut impl FnMut() -> i64) -> Geometry<f64> {
        let kind = number() & 7;
        let is_polygon = matches!(kind, 2 | 5..);
        let size = if is_polygon { 3 } else { 4 };
        let path = (0..size).map(|_| coord([number() & 7, number() & 7]));
        let path: LineString<f64> = path.collect();
        match kind {
            0 => path.into(),
            1 => MultiPoint::from(path.0).into(),
            2 => Polygon::new(path, vec![]).into(),
            _ => {
                let part = if is_polygon {
                    Polygon::new(path, vec![]).into()
                } else {
                    path.into()
                };
                Geometry::GeometryCollection(vec![part, random_shape(number)].into())
            }
        }
    }

    /// Maps that keep all relations. The result has no digits left for the places where the
    /// segments cross, or for the angles between them.
    #[test]
    fn matrices_stay_the_same_in_distorted_shapes() {
        let far = |x: f64, y: f64| move |c: Coord<f64>| coord_of(c.x + x, c.y + y);
        let coarse = |c: Coord<f64>| coord_of(c.x * 256.0 + 2f64.powi(60), c.y * 256.0);
        // These keep areas, but compute them from numbers of up to 2^51 to 2^59.
        let thin =
            |k: f64| move |c: Coord<f64>| coord_of(k * (c.x + c.y) + c.x, k * (c.x + c.y) - c.y);
        let flat = |c: Coord<f64>| coord_of(c.x + 2f64.powi(49) * c.y, c.y);
        let steep = |c: Coord<f64>| coord_of(c.x, c.y + 2f64.powi(49) * c.x);
        let maps: [&dyn Fn(Coord<f64>) -> Coord<f64>; 8] = [
            &far(-(2f64.powi(52)), 2f64.powi(52)),
            &far(0.0, 2f64.powi(46)),
            &coarse,
            &thin(2f64.powi(23)),
            &thin(2f64.powi(24)),
            &thin(2f64.powi(26)),
            &flat,
            &steep,
        ];
        let matrix = |a: &Geometry<f64>, b: &Geometry<f64>| {
            let matrix = exact(a, b).unwrap().unwrap();
            format!("{matrix:?}")
        };
        let mut number = numbers(20);
        let mut matrices = HashMap::new();
        for _ in 0..250 {
            let [a, b] = [(); 2].map(|()| random_shape(&mut number));
            let expected = matrix(&a, &b);
            for (k, map) in maps.iter().enumerate() {
                let [p, q] = [&a, &b].map(|g| g.map_coords(map));
                assert_eq!(matrix(&p, &q), expected, "map {k}: {a:?} {b:?}");
            }
            *matrices.entry(expected).or_insert(0) += 1;
        }
        assert!(matrices.len() > 50, "{}", matrices.len());
    }
}
