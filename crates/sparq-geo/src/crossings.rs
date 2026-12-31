//! Limits on the work and the output of overlays, relations and distances.
//!
//! An overlay splits its segments wherever they meet, so its output grows with the
//! number of meeting pairs, which can be the product of the operand sizes. The pairs
//! are counted here first, and an overlay above a limit is an ordinary error.
//!
//! A relation compares all pairs of segments with touching bounding boxes, and keeps the
//! crossings within one operand. A distance in metres compares every vertex with every
//! segment. In coordinate units it is a search for the nearest segments, which is only
//! long if most of them are about equally near. `skills/geosparql/SKILL.md` describes the
//! limits for users.

use crate::GeoError;
use geo::line_intersection::{line_intersection, LineIntersection};
use geo::{BoundingRect, CoordsIter, Distance, Euclidean, Intersects};
use geo_types::{Coord, Geometry, Line, LineString, MultiPolygon, Point, Polygon, Rect};
use i_overlay::limit::{within, SplitLimit};
use rstar::{PointDistance, RTree, RTreeObject, AABB};
use std::cell::Cell;
use std::f64::consts::PI;

/// The most pairs of segments that may meet in one overlay, beyond one per segment of
/// the operands.
const MAX_CROSSINGS: usize = 100_000;
/// The same for the outline of a buffer, beyond one per two of its segments. It is higher,
/// because the offset copies of an ordinary detailed outline cross each other often.
const MAX_BUFFER_CROSSINGS: usize = 150_000;
/// The most segments in the outline of a buffer before its parts are merged.
const MAX_BUFFER_SEGMENTS: usize = 750_000;
/// The most work spent on finding those pairs, and so on the overlay: one unit for each
/// pair of bounding boxes that is compared, and [`NEAR_PAIR_WORK`] or more if they touch.
const MAX_WORK: usize = 500_000_000;
const NEAR_PAIR_WORK: usize = 100;
/// The most parts that the columns of a large overlay may cut the segments into, and the
/// most pairs of parts of one column that overlap along y.
const MAX_COLUMN_PARTS: u64 = 5_000_000;
const MAX_COLUMN_PAIRS: u64 = 2_000_000_000;
/// `i_overlay` compares all pairs again, up to about this often, while it has to round
/// the crossings.
const ROUNDS: u64 = 10;
/// The most work of `i_overlay` on splitting the segments of one overlay, over all rounds.
const MAX_SPLITTING: SplitLimit = SplitLimit {
    pairs: 3 * (MAX_COLUMN_PAIRS / 2) as usize,
    splits: 4_000_000,
};
/// The work for a polygon that a line is clipped to: for each segment, for each pair with
/// touching bounding boxes, and for each crossing, which costs more if there are many.
/// Every line repeats it.
const CLIP_WORK: usize = 20;
const NEAR_PAIR_CLIP_WORK: usize = 3;
const CROSSING_CLIP_WORK: usize = 500;
/// The work for each pair of segments with touching bounding boxes in a relation.
const NEAR_PAIR_RELATION_WORK: usize = 5;
/// The most work spent on locating the nodes and paths of one operand of a relation in
/// the other, in units of about one vertex of a ring.
const MAX_LOCATE_WORK: u64 = 10_000_000_000;
/// The most pairs of vertices, one of each operand, for a distance in metres. The work
/// is in proportion to these pairs.
const MAX_METRE_PAIRS: usize = 100_000_000;
/// The most such pairs for a distance in coordinate units that `geo` computes, and the
/// most segments that [`nearest`] compares with a vertex above that.
const MAX_PLANAR_PAIRS: usize = 50_000_000;
const MAX_NEAREST_WORK: usize = 25_000_000;
/// The most pairs of points for two sets of points, which `geo` compares directly.
const MAX_POINT_PAIRS: usize = 1_000_000_000;

pub(crate) fn too_complex() -> GeoError {
    GeoError::Unsupported(
        "geometries with this many segments, or with segments that meet this often".to_string(),
    )
}

/// Runs an overlay that passed its check. The check counts the crossings once, but
/// `i_overlay` rounds them to its grid and compares the segments again, and segments that
/// nearly coincide can then meet more often. Above the limit it is an error.
pub(crate) fn overlay<T>(run: impl FnOnce() -> T) -> Result<T, GeoError> {
    within(MAX_SPLITTING, run).ok_or_else(too_complex)
}

/// Checks that the distance in metres between `a` and `b` takes at most
/// [`MAX_METRE_PAIRS`]. Above that, it is an error unless they intersect: then it returns
/// `true`, and the distance is 0.
pub(crate) fn check_distance(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<bool, GeoError> {
    if a.coords_count().saturating_mul(b.coords_count()) <= MAX_METRE_PAIRS {
        return Ok(false);
    }
    if meet(a, b)? {
        return Ok(true);
    }
    Err(too_complex())
}

/// The distance in coordinate units between two geometries with many vertices, or `None`
/// if they are small enough for `geo`, which has no limit on its search. A path has two
/// or more coordinates, or none.
pub(crate) fn planar_distance(
    a: &Geometry<f64>,
    b: &Geometry<f64>,
) -> Result<Option<f64>, GeoError> {
    let pairs = a.coords_count().saturating_mul(b.coords_count());
    if pairs <= MAX_PLANAR_PAIRS {
        return Ok(None);
    }
    if let (Geometry::MultiPoint(_), Geometry::MultiPoint(_)) = (a, b) {
        if pairs <= MAX_POINT_PAIRS {
            return Ok(None);
        }
        return nearest(a, b, MAX_NEAREST_WORK).map(Some);
    }
    if meet(a, b)? {
        return Ok(Some(0.0));
    }
    nearest(a, b, MAX_NEAREST_WORK).map(Some)
}

/// Whether two geometries with many vertices intersect. Without a pair of segments that
/// meet, they do so only if a point or the start of a path of one is in the other.
fn meet(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<bool, GeoError> {
    match (a.bounding_rect(), b.bounding_rect()) {
        (Some(r), Some(s)) if r.intersects(&s) => {}
        _ => return Ok(false),
    }
    let (of_a, of_b) = (Operand::new(a), Operand::new(b));
    let work_a = (of_a.parts as u64).saturating_mul(of_b.visit as u64);
    let work_b = (of_b.parts as u64).saturating_mul(of_a.visit as u64);
    if work_a.saturating_add(work_b) > MAX_LOCATE_WORK {
        return Err(too_complex());
    }
    let split = of_a.lines.len();
    let lines = [of_a.lines, of_b.lines].concat();
    let mut found = false;
    // The first pair that meets ends the sweep.
    let result = sweep_up_to(0, Near::Boxes(NEAR_PAIR_RELATION_WORK), &lines, |i, j| {
        found = i < split && j >= split && line_intersection(lines[i], lines[j]).is_some();
        found
    });
    if found {
        return Ok(true);
    }
    result?;
    let inside = |from: &Geometry<f64>, to: &Geometry<f64>| {
        let mut coords = Vec::new();
        starts(from, &mut coords);
        coords.into_iter().any(|c| to.intersects(&Point(c)))
    };
    Ok(inside(a, b) || inside(b, a))
}

/// Adds the points of `g` and the first vertex of each line and ring.
fn starts(g: &Geometry<f64>, out: &mut Vec<Coord<f64>>) {
    let first = |path: &LineString<f64>| path.0.first().copied();
    match g {
        Geometry::Point(p) => out.push(p.0),
        Geometry::MultiPoint(all) => out.extend(all.iter().map(|p| p.0)),
        Geometry::Line(l) => out.push(l.start),
        Geometry::LineString(l) => out.extend(first(l)),
        Geometry::MultiLineString(lines) => out.extend(lines.iter().filter_map(first)),
        Geometry::Polygon(p) => out.extend(rings(p).filter_map(first)),
        Geometry::MultiPolygon(all) => out.extend(all.iter().flat_map(rings).filter_map(first)),
        Geometry::GeometryCollection(parts) => parts.iter().for_each(|part| starts(part, out)),
        Geometry::Rect(rect) => out.push(rect.min()),
        Geometry::Triangle(triangle) => out.push(triangle.v1()),
    }
}

/// A segment that counts how often it is compared with a point.
struct Counted<'a>(Line<f64>, &'a Cell<usize>);

impl RTreeObject for Counted<'_> {
    type Envelope = AABB<[f64; 2]>;
    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(self.0.start.into(), self.0.end.into())
    }
}

impl PointDistance for Counted<'_> {
    fn distance_2(&self, point: &[f64; 2]) -> f64 {
        self.1.set(self.1.get() + 1);
        Euclidean.distance(Coord::from(*point), &self.0).powi(2)
    }
}

/// The distance between two geometries that do not intersect. It is the least one from a
/// vertex of either to a segment or a point of the other.
fn nearest(a: &Geometry<f64>, b: &Geometry<f64>, max_work: usize) -> Result<f64, GeoError> {
    let work = Cell::new(0);
    let mut least = f64::INFINITY;
    for (from, to) in [(a, b), (b, a)] {
        let mut lines = Operand::new(to).lines;
        points(to, &mut lines);
        let tree = RTree::bulk_load(lines.into_iter().map(|l| Counted(l, &work)).collect());
        for c in from.coords_iter() {
            if let Some(Counted(line, _)) = tree.nearest_neighbor([c.x, c.y]) {
                least = least.min(Euclidean.distance(c, line));
            }
            if work.get() > max_work {
                return Err(too_complex());
            }
        }
    }
    Ok(least)
}

/// Adds the points of `g` as segments without a length.
fn points(g: &Geometry<f64>, out: &mut Vec<Line<f64>>) {
    match g {
        Geometry::Point(p) => out.push(Line::new(p.0, p.0)),
        Geometry::MultiPoint(all) => out.extend(all.iter().map(|p| Line::new(p.0, p.0))),
        Geometry::GeometryCollection(parts) => parts.iter().for_each(|part| points(part, out)),
        _ => {}
    }
}

struct Span {
    start: f64,
    end: f64,
    min: Coord<f64>,
    max: Coord<f64>,
    index: usize,
}

/// Calls `visit(i, j)`, with `i < j`, for each pair of `lines` whose bounding boxes
/// touch. `visit` returns whether the pair counts towards the limit on crossings.
pub(crate) fn sweep(
    lines: &[Line<f64>],
    visit: impl FnMut(usize, usize) -> bool,
) -> Result<(), GeoError> {
    overlay_sweep(MAX_CROSSINGS.saturating_add(lines.len()), lines, visit)
}

fn overlay_sweep(
    max_crossings: usize,
    lines: &[Line<f64>],
    visit: impl FnMut(usize, usize) -> bool,
) -> Result<(), GeoError> {
    // From 16,000 segments, `i_overlay` cuts them into about this many columns and
    // compares a near pair in each column that it shares.
    let columns = if lines.len() < 16_000 {
        0.0
    } else {
        (lines.len() as f64).sqrt()
    };
    let pairs = column_pairs(lines, columns)?;
    let (crossings, _) = sweep_up_to(max_crossings, Near::Segments(columns), lines, visit)?;
    if crossings > 0 && pairs > MAX_COLUMN_PAIRS / ROUNDS {
        return Err(too_complex());
    }
    Ok(())
}

/// Checks the parts of `lines` in each column, also those that the sweep does not visit:
/// `i_overlay` compares the ones that overlap along y.
fn column_pairs(lines: &[Line<f64>], columns: f64) -> Result<u64, GeoError> {
    if columns == 0.0 {
        return Ok(0);
    }
    let xs = || lines.iter().flat_map(|l| [l.start.x, l.end.x]);
    let left = xs().fold(f64::INFINITY, f64::min);
    let width = xs().fold(f64::NEG_INFINITY, f64::max) - left;
    if width <= 0.0 {
        return Ok(0);
    }
    let step = width / columns.floor();
    let column = |x: f64| ((x - left) / step) as usize;
    let range = |l: &Line<f64>| column(l.start.x.min(l.end.x))..=column(l.start.x.max(l.end.x));
    let parts: u64 = lines.iter().map(|l| range(l).count() as u64).sum();
    if parts > MAX_COLUMN_PARTS {
        return Err(too_complex());
    }
    let mut spans: Vec<Vec<(f64, f64)>> = vec![Vec::new(); columns as usize + 2];
    for l in lines {
        let (a, b) = if l.start.x <= l.end.x {
            (l.start, l.end)
        } else {
            (l.end, l.start)
        };
        for i in range(l) {
            let at = |edge: usize| {
                let t = (left + edge as f64 * step - a.x) / (b.x - a.x);
                a.y + (b.y - a.y) * t.clamp(0.0, 1.0)
            };
            let (y, z) = if a.x < b.x {
                (at(i), at(i + 1))
            } else {
                (a.y, b.y)
            };
            spans[i].push((y.min(z), y.max(z)));
        }
    }
    let mut pairs = 0_u64;
    for spans in &mut spans {
        spans.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        for (i, span) in spans.iter().enumerate() {
            pairs += spans[i + 1..].partition_point(|s| s.0 <= span.1) as u64;
        }
    }
    if pairs > MAX_COLUMN_PAIRS {
        return Err(too_complex());
    }
    Ok(pairs)
}

/// Which pairs a sweep has to visit, and their work.
#[derive(Clone, Copy)]
enum Near {
    /// The pairs that can meet, with [`NEAR_PAIR_WORK`] for each of the columns they share.
    Segments(f64),
    /// The pairs that can be within this distance, with [`NEAR_PAIR_WORK`].
    Within(f64),
    /// All pairs with touching bounding boxes, with this work.
    Boxes(usize),
}

/// Returns the number of crossings and the work.
fn sweep_up_to(
    max_crossings: usize,
    near: Near,
    lines: &[Line<f64>],
    mut visit: impl FnMut(usize, usize) -> bool,
) -> Result<(usize, usize), GeoError> {
    // The sweep direction is oblique, so that the segments of a horizontal or a
    // vertical side do not all overlap along it.
    let along = |c: Coord<f64>| c.x + 0.618 * c.y;
    let largest = lines
        .iter()
        .flat_map(|l| [l.start.x, l.start.y, l.end.x, l.end.y])
        .fold(0.0, |m: f64, v| m.max(v.abs()));
    let rounding = largest * 1e-15;
    let margin = match near {
        Near::Within(distance) => distance,
        _ => 0.0,
    };
    let mut spans: Vec<Span> = lines
        .iter()
        .enumerate()
        .map(|(index, l)| {
            let min = Coord {
                x: l.start.x.min(l.end.x) - margin,
                y: l.start.y.min(l.end.y) - margin,
            };
            let max = Coord {
                x: l.start.x.max(l.end.x),
                y: l.start.y.max(l.end.y),
            };
            let (a, b) = match near {
                Near::Segments(_) | Near::Within(_) => (along(l.start), along(l.end)),
                Near::Boxes(_) => (along(min), along(max)),
            };
            Span {
                start: a.min(b) - rounding - 2.0 * margin,
                end: a.max(b) + rounding,
                min,
                max,
                index,
            }
        })
        .collect();
    spans.sort_unstable_by(|a, b| a.start.total_cmp(&b.start));

    let left = spans.iter().map(|s| s.min.x).fold(f64::INFINITY, f64::min);
    let width = spans
        .iter()
        .map(|s| s.max.x)
        .fold(f64::NEG_INFINITY, f64::max)
        - left;
    let (pair_work, per_unit) = match near {
        Near::Segments(columns) if width > 0.0 => (NEAR_PAIR_WORK, columns / width),
        Near::Segments(_) | Near::Within(_) => (NEAR_PAIR_WORK, 0.0),
        Near::Boxes(work) => (work, 0.0),
    };

    let (mut work, mut crossings) = (0_usize, 0_usize);
    for (i, a) in spans.iter().enumerate() {
        for b in &spans[i + 1..] {
            if b.start > a.end {
                break;
            }
            work += 1;
            if a.min.x <= b.max.x && b.min.x <= a.max.x && a.min.y <= b.max.y && b.min.y <= a.max.y
            {
                let shared = a.max.x.min(b.max.x) - a.min.x.max(b.min.x);
                work += pair_work * (1 + (shared * per_unit) as usize);
                crossings += usize::from(visit(a.index.min(b.index), a.index.max(b.index)));
                if crossings > max_crossings {
                    return Err(too_complex());
                }
            }
        }
        if work > MAX_WORK {
            return Err(too_complex());
        }
    }
    Ok((crossings, work))
}

/// Checks that an overlay of `lines` stays within the limits. Only pairs where one
/// segment splits the other count, so shared vertices and shared segments do not.
pub(crate) fn check_overlay(lines: Vec<Line<f64>>) -> Result<(), GeoError> {
    check_up_to(MAX_CROSSINGS.saturating_add(lines.len()), lines)
}

/// Which of `points` are within `reach` of one of `lines`.
pub(crate) fn near_lines(
    points: &[Coord<f64>],
    lines: &[Line<f64>],
    reach: f64,
) -> Result<Vec<bool>, GeoError> {
    let mut near = vec![false; points.len()];
    if points.is_empty() || lines.is_empty() {
        return Ok(near);
    }
    let mut all: Vec<_> = points.iter().map(|c| Line::new(*c, *c)).collect();
    all.extend(lines);
    let max = MAX_CROSSINGS.saturating_add(all.len());
    sweep_up_to(max, Near::Within(reach), &all, |i, j| {
        if i < points.len() && j >= points.len() && !near[i] {
            near[i] = Euclidean.distance(points[i], &all[j]) <= reach;
        }
        false
    })?;
    Ok(near)
}

/// Checks that `polygons` can be overlaid with `lines`, one line at a time.
pub(crate) fn check_clip(
    lines: &[LineString<f64>],
    polygons: &MultiPolygon<f64>,
) -> Result<(), GeoError> {
    let mut all: Vec<_> = ring_lines(polygons).collect();
    if lines
        .len()
        .saturating_mul(all.len())
        .saturating_mul(CLIP_WORK)
        > MAX_WORK
    {
        return Err(too_complex());
    }
    let near = Near::Boxes(NEAR_PAIR_CLIP_WORK);
    let (crossings, work) = sweep_up_to(MAX_CROSSINGS, near, &all, |i, j| {
        line_intersection(all[i], all[j]).is_some_and(|x| x.is_proper())
    })?;
    let per_line = crossings * (CROSSING_CLIP_WORK + crossings / 25) + work;
    if lines.len().saturating_mul(per_line) > MAX_WORK {
        return Err(too_complex());
    }
    all.extend(lines.iter().flat_map(LineString::lines));
    check_overlay(all)
}

fn check_up_to(max_crossings: usize, mut lines: Vec<Line<f64>>) -> Result<(), GeoError> {
    // `i_overlay` works on a grid of about 2^30 steps per extent. Segments that are apart
    // by less than a step can meet there, so the pairs are counted on a similar grid.
    let bounds = lines
        .iter()
        .flat_map(|l| [l.start, l.end])
        .fold(None, |r, c| match r {
            None => Some((c, c)),
            Some((min, max)) => Some((
                Coord {
                    x: c.x.min(min.x),
                    y: c.y.min(min.y),
                },
                Coord {
                    x: c.x.max(max.x),
                    y: c.y.max(max.y),
                },
            )),
        });
    let Some((min, max)) = bounds else {
        return Ok(());
    };
    let half = (max - min) / 2.0;
    let steps = (28.0 - half.x.max(half.y).log2().trunc()).exp2();
    if !steps.is_finite() {
        return Ok(()); // All coordinates are equal.
    }
    let snap = |c: Coord<f64>| Coord {
        x: ((c.x - min.x - half.x) * steps).round(),
        y: ((c.y - min.y - half.y) * steps).round(),
    };
    for line in &mut lines {
        *line = ordered(snap(line.start), snap(line.end));
    }
    // It also merges equal segments before it looks for crossings.
    lines.sort_unstable_by_key(grid_key);
    lines.dedup();
    lines.retain(|l| l.start != l.end);
    overlay_sweep(max_crossings, &lines, |i, j| splits(lines[i], lines[j]))
}

fn ordered(a: Coord<f64>, b: Coord<f64>) -> Line<f64> {
    if (a.x, a.y) <= (b.x, b.y) {
        Line::new(a, b)
    } else {
        Line::new(b, a)
    }
}

/// The sort key of a segment with grid coordinates.
fn grid_key(l: &Line<f64>) -> [i64; 4] {
    [l.start.x, l.start.y, l.end.x, l.end.y].map(|v| v as i64)
}

/// The rings of an operand, with grid coordinates and no closing vertex.
pub(crate) type GridRings = Vec<Vec<Coord<f64>>>;

/// The vertices within this many cells of an edge are taken to lie on it.
const REACH: f64 = 2.0;

/// Makes each edge pass through the vertices of the other operand within [`REACH`] of it,
/// and checks that the overlay of the result still stays within the limits. Where the
/// operands touch like this, an edge also passes through such vertices of its own operand.
///
/// It makes edges that almost coincide share their vertices. An overlay would otherwise
/// round the many crossings of such edges to cells that cross again, and return a result
/// many times larger than its operands.
pub(crate) fn share_near_vertices(
    operands: &mut [GridRings; 2],
    closed: [bool; 2],
) -> Result<(), GeoError> {
    fn edges(
        path: &[Coord<f64>],
        closed: bool,
    ) -> impl Iterator<Item = (Coord<f64>, Coord<f64>)> + '_ {
        let count = path.len().saturating_sub(usize::from(!closed));
        let next = path.iter().cycle().skip(1);
        path.iter().zip(next).take(count).map(|(a, b)| (*a, *b))
    }
    let max = MAX_CROSSINGS + operands.iter().flatten().map(Vec::len).sum::<usize>();
    let mut tagged = Vec::with_capacity(max - MAX_CROSSINGS);
    for (operand, rings) in operands.iter().enumerate() {
        let edges = rings
            .iter()
            .flat_map(|ring| edges(ring, closed[operand]))
            .filter(|(a, b)| a != b);
        tagged.extend(edges.map(|(a, b)| (ordered(a, b), operand)));
    }
    tagged.sort_unstable_by_key(|(line, _)| grid_key(line));
    // The distinct edges, and which operands have each.
    let (mut lines, mut owners) = (Vec::new(), Vec::new());
    for (line, operand) in tagged {
        if lines.last() != Some(&line) {
            lines.push(line);
            owners.push([false; 2]);
        }
        owners.last_mut().expect("just added")[operand] = true;
    }

    let mut touches = vec![false; lines.len()];
    // The vertices near each edge: its index, how far along it they are, themselves, and
    // the edge that they come from.
    let mut near: Vec<(usize, f64, Coord<f64>, usize)> = Vec::new();
    // Two edges with a vertex near the other count as a crossing, as in an overlay.
    sweep_up_to(max, Near::Within(REACH), &lines, |i, j| {
        let before = near.len();
        for (edge, from) in [(i, j), (j, i)] {
            let other = lines[from];
            let Line { start, end } = lines[edge];
            let d = end - start;
            let squared_length = d.x * d.x + d.y * d.y;
            for v in [other.start, other.end] {
                let e = v - start;
                let along = e.x * d.x + e.y * d.y;
                let within = cross(d, e).powi(2) <= REACH * REACH * squared_length;
                if within && along > 0.0 && along < squared_length && v != start && v != end {
                    near.push((edge, along, v, from));
                }
            }
        }
        let found = near.len() > before;
        let (p, q) = (owners[i], owners[j]);
        if found && (p[0] && q[1] || p[1] && q[0]) {
            (touches[i], touches[j]) = (true, true);
        }
        found
    })?;
    near.retain(|(edge, _, _, from)| touches[*edge] && touches[*from]);
    if near.is_empty() {
        return Ok(());
    }
    near.sort_unstable_by(|(i, s, v, _), (j, t, w, _)| {
        let place = i.cmp(j).then(s.total_cmp(t));
        place.then(v.x.total_cmp(&w.x)).then(v.y.total_cmp(&w.y))
    });
    near.dedup_by_key(|n| (n.0, n.2));
    // Each occurrence of an edge gets its vertices, so the total is counted. Without repeats
    // inside an operand, an edge occurs at most twice.
    let most = max.max(2 * near.len());
    let mut added = 0;
    let rings = operands.iter_mut().zip(closed);
    for (ring, closed) in
        rings.flat_map(|(rings, closed)| rings.iter_mut().map(move |r| (r, closed)))
    {
        let mut path = Vec::with_capacity(ring.len());
        for (a, b) in edges(ring, closed) {
            path.push(a);
            let line = ordered(a, b);
            let Ok(i) = lines.binary_search_by_key(&grid_key(&line), grid_key) else {
                continue; // It has no length.
            };
            let of_line = near.partition_point(|n| n.0 < i)..near.partition_point(|n| n.0 <= i);
            added += of_line.len();
            if added > most {
                return Err(too_complex());
            }
            let through = near[of_line].iter().map(|n| n.2);
            if line.start == a {
                path.extend(through);
            } else {
                path.extend(through.rev());
            }
        }
        path.extend(ring.last().filter(|_| !closed));
        *ring = path;
    }
    let rings = operands.iter().zip(closed);
    let edges = rings.flat_map(|(rings, closed)| rings.iter().flat_map(move |r| edges(r, closed)));
    check_up_to(max, edges.map(|(a, b)| Line::new(a, b)).collect())
}

/// Whether two different segments, with grid coordinates and touching bounding boxes,
/// meet anywhere but at a shared endpoint.
fn splits(p: Line<f64>, q: Line<f64>) -> bool {
    // The coordinates are below 2^29, so this is exact.
    let side = |l: Line<f64>, c: Coord<f64>| {
        let (d, e) = (l.end - l.start, c - l.start);
        (d.x as i64 * e.y as i64 - d.y as i64 * e.x as i64).signum()
    };
    let (a, b) = (side(p, q.start), side(p, q.end));
    if a * b > 0 {
        return false;
    }
    if a == 0 && b == 0 {
        // On one line: they overlap, or touch at an endpoint.
        return p.end != q.start && q.end != p.start;
    }
    side(q, p.start) * side(q, p.end) <= 0
        && ![q.start, q.end]
            .iter()
            .any(|c| *c == p.start || *c == p.end)
}

/// What the check of a relation needs of one operand.
pub(crate) struct Operand {
    pub(crate) lines: Vec<Line<f64>>,
    /// How many nodes and paths are located in the other operand, and the work to locate
    /// one of the other's in this one.
    parts: usize,
    visit: usize,
    /// The nodes where the geometry meets itself, if it is prepared.
    nodes: usize,
}

impl Operand {
    pub(crate) fn new(g: &Geometry<f64>) -> Self {
        let mut lines = Vec::new();
        let (parts, visit) = relation_lines(g, &mut lines);
        let nodes = 0;
        Operand {
            lines,
            parts,
            visit,
            nodes,
        }
    }
}

/// Checks that `geo` can compute the relation of `a` and `b`. It compares each pair of
/// segments with touching bounding boxes, and keeps a node with its edges wherever a
/// segment of one operand crosses another of the same operand or ends inside any other.
/// An operand may be prepared: then the result of [`check_prepared`] goes with it.
pub(crate) fn check_relation_of(
    (a, prepared_a): (&Geometry<f64>, Option<&Operand>),
    (b, prepared_b): (&Geometry<f64>, Option<&Operand>),
) -> Result<(), GeoError> {
    let (rect_a, rect_b) = match (a.bounding_rect(), b.bounding_rect()) {
        (Some(r), Some(s)) if r.intersects(&s) => (r, s),
        _ => return Ok(()), // The answer follows from the boxes.
    };
    let mut lines = Vec::new();
    // Of a prepared operand, only the segments that can meet the other one matter.
    let mut add = |g: &Geometry<f64>, prepared: Option<&Operand>, other: Rect<f64>| {
        if let Some(p) = prepared {
            let near = |l: &&Line<f64>| l.bounding_rect().intersects(&other);
            lines.extend(p.lines.iter().filter(near));
            return (p.parts, p.visit, p.nodes, lines.len());
        }
        let mut operand = Operand::new(g);
        lines.append(&mut operand.lines);
        (operand.parts, operand.visit, 0, lines.len())
    };
    let (parts_a, visit_a, nodes_a, of_a) = add(a, prepared_a, rect_b);
    let (parts_b, visit_b, nodes_b, _) = add(b, prepared_b, rect_a);
    let locate = |nodes: usize| {
        // The work limit exceeds a 32-bit address space.
        let nodes = (nodes as u64)
            .saturating_add(nodes_a as u64)
            .saturating_add(nodes_b as u64);
        let to_b = nodes.saturating_add(parts_a as u64);
        let to_a = nodes.saturating_add(parts_b as u64);
        let work = to_b.saturating_mul(visit_b as u64);
        work.saturating_add(to_a.saturating_mul(visit_a as u64))
    };
    let pairs = lines.len().saturating_mul(lines.len()) / 2;
    if pairs <= MAX_CROSSINGS && locate(pairs) <= MAX_LOCATE_WORK {
        return Ok(());
    }
    if locate(count_nodes(&lines, of_a)?) > MAX_LOCATE_WORK {
        return Err(too_complex());
    }
    Ok(())
}

/// Checks that `geo` can prepare `g` for relations.
#[cfg(any(feature = "engine", feature = "topology_index"))]
pub(crate) fn check_prepared(g: &Geometry<f64>) -> Result<Operand, GeoError> {
    let mut operand = Operand::new(g);
    operand.nodes = count_nodes(&operand.lines, operand.lines.len())?;
    Ok(operand)
}

/// Calls `visit(i, j)`, with `i < j`, for each pair of `lines` whose bounding boxes touch.
/// `visit` returns whether they meet other than at their ends, which is limited.
pub(crate) fn touching_pairs(
    lines: &[Line<f64>],
    visit: impl FnMut(usize, usize) -> bool,
) -> Result<(), GeoError> {
    let max = MAX_CROSSINGS.saturating_add(lines.len());
    sweep_up_to(max, Near::Boxes(NEAR_PAIR_RELATION_WORK), lines, visit).map(drop)
}

/// The places where two of `lines` meet other than at an end of both. Each is a bit larger
/// than the error of the intersection that `geo` computes.
pub(crate) fn self_crossings(lines: &[Line<f64>]) -> Result<Vec<Rect<f64>>, GeoError> {
    let mut found = Vec::new();
    touching_pairs(lines, |i, j| {
        let (p, q) = (lines[i], lines[j]);
        let (d, e) = (p.delta(), q.delta());
        let squares = (d.x * d.x + d.y * d.y) * (e.x * e.x + e.y * e.y);
        let area = cross(d, e);
        // Neighbours on a path only meet at their common end, unless one runs back.
        if (is_end(p, q.start) || is_end(p, q.end)) && area * area > 1e-18 * squares {
            return false;
        }
        let place = match line_intersection(p, q) {
            Some(LineIntersection::SinglePoint {
                intersection: c, ..
            }) if !(is_end(p, c) && is_end(q, c)) => {
                // The error grows as the directions of the segments come closer.
                let sine = area.abs() / squares.sqrt();
                let reach = c.x.abs().max(c.y.abs()) * (1e-10 + 1e-14 / sine);
                let by = Coord { x: reach, y: reach };
                Rect::new(c - by, c + by)
            }
            Some(LineIntersection::Collinear { intersection }) => intersection.bounding_rect(),
            _ => return false,
        };
        found.push(place);
        true
    })?;
    Ok(found)
}

fn is_end(l: Line<f64>, c: Coord<f64>) -> bool {
    l.start == c || l.end == c
}

/// Whether one of `lines` runs through one of `places`.
pub(crate) fn any_through(places: &[Rect<f64>], lines: &[Line<f64>]) -> Result<bool, GeoError> {
    if places.is_empty() || lines.is_empty() {
        return Ok(false);
    }
    let diagonals = places.iter().map(|r| Line::new(r.min(), r.max()));
    let all: Vec<_> = diagonals.chain(lines.iter().copied()).collect();
    let mut found = false;
    // The first one ends the sweep.
    let near = Near::Boxes(NEAR_PAIR_RELATION_WORK);
    let result = sweep_up_to(0, near, &all, |i, j| {
        found = i < places.len() && j >= places.len() && places[i].intersects(&all[j]);
        found
    });
    if found {
        return Ok(true);
    }
    result.map(|_| false)
}

/// Counts the nodes of a relation, where the first `of_a` lines are one operand.
fn count_nodes(lines: &[Line<f64>], of_a: usize) -> Result<usize, GeoError> {
    let max = MAX_CROSSINGS.saturating_add(lines.len());
    let near = Near::Boxes(NEAR_PAIR_RELATION_WORK);
    let (nodes, _) = sweep_up_to(max, near, lines, |i, j| {
        let (p, q) = (lines[i], lines[j]);
        match line_intersection(p, q) {
            None => false,
            Some(LineIntersection::SinglePoint {
                intersection,
                is_proper,
            }) => {
                if is_proper {
                    (i < of_a) == (j < of_a)
                } else {
                    !(is_end(p, intersection) && is_end(q, intersection))
                }
            }
            Some(LineIntersection::Collinear { .. }) => !(is_end(p, q.start) && is_end(p, q.end)),
        }
    })?;
    Ok(nodes)
}

/// Adds the segments of `g`. Returns the `parts` and the `visit` of an [`Operand`].
fn relation_lines(g: &Geometry<f64>, out: &mut Vec<Line<f64>>) -> (usize, usize) {
    fn add<'a>(
        paths: impl Iterator<Item = &'a LineString<f64>>,
        cost: impl Fn(usize) -> (usize, usize),
        out: &mut Vec<Line<f64>>,
    ) -> (usize, usize) {
        total(paths.map(|path| {
            out.extend(path.lines());
            cost(path.0.len())
        }))
    }
    fn total(costs: impl Iterator<Item = (usize, usize)>) -> (usize, usize) {
        costs.fold((0, 0), |(a, b), (c, d)| (a + c, b + d))
    }
    let line = |n| (3, 5 * n);
    let ring = |n| (2, n + 8);
    match g {
        Geometry::Point(_) => (1, 1),
        Geometry::MultiPoint(points) => (points.0.len(), points.0.len()),
        Geometry::Line(l) => add([LineString::from(*l)].iter(), line, out),
        Geometry::LineString(l) => add(std::iter::once(l), line, out),
        Geometry::MultiLineString(lines) => add(lines.iter(), line, out),
        Geometry::Polygon(p) => add(rings(p), ring, out),
        Geometry::MultiPolygon(polygons) => add(polygons.iter().flat_map(rings), ring, out),
        Geometry::GeometryCollection(parts) => {
            total(parts.iter().map(|part| relation_lines(part, out)))
        }
        Geometry::Rect(rect) => relation_lines(&rect.to_polygon().into(), out),
        Geometry::Triangle(triangle) => relation_lines(&triangle.to_polygon().into(), out),
    }
}

fn rings(p: &Polygon<f64>) -> impl Iterator<Item = &LineString<f64>> {
    std::iter::once(p.exterior()).chain(p.interiors())
}

/// The segments of every ring of `polygons`.
pub(crate) fn ring_lines(polygons: &MultiPolygon<f64>) -> impl Iterator<Item = Line<f64>> + '_ {
    polygons.iter().flat_map(rings).flat_map(LineString::lines)
}

/// Checks that the buffer of `g` stays within the limits.
pub(crate) fn check_buffer(g: &Geometry<f64>, radius: f64) -> Result<(), GeoError> {
    let mut lines = Vec::new();
    buffer_lines(g, radius, &mut lines)?;
    check_up_to(MAX_BUFFER_CROSSINGS + lines.len() / 2, lines)
}

fn check_segments(lines: &[Line<f64>]) -> Result<(), GeoError> {
    if lines.len() > MAX_BUFFER_SEGMENTS {
        return Err(too_complex());
    }
    Ok(())
}

/// Adds the segments that `geo` merges into the buffer of `g`: circles around points,
/// and offset copies of each path with round joins and caps.
fn buffer_lines(g: &Geometry<f64>, radius: f64, out: &mut Vec<Line<f64>>) -> Result<(), GeoError> {
    match g {
        Geometry::Polygon(p) => polygon(p, radius, out),
        Geometry::MultiPolygon(polygons) => {
            polygons.iter().try_for_each(|p| polygon(p, radius, out))
        }
        Geometry::Rect(rect) => polygon(&rect.to_polygon(), radius, out),
        Geometry::Triangle(triangle) => polygon(&triangle.to_polygon(), radius, out),
        Geometry::GeometryCollection(parts) => parts
            .iter()
            .try_for_each(|part| buffer_lines(part, radius, out)),
        _ if radius <= 0.0 => Ok(()),
        Geometry::Point(p) => stroke(&LineString(vec![p.0]), radius, out),
        Geometry::MultiPoint(points) => points
            .iter()
            .try_for_each(|p| stroke(&LineString(vec![p.0]), radius, out)),
        Geometry::Line(line) => stroke(&LineString(vec![line.start, line.end]), radius, out),
        Geometry::LineString(line) => stroke(line, radius, out),
        Geometry::MultiLineString(lines) => {
            lines.iter().try_for_each(|line| stroke(line, radius, out))
        }
    }
}

fn polygon(p: &Polygon<f64>, radius: f64, out: &mut Vec<Line<f64>>) -> Result<(), GeoError> {
    for (i, ring) in rings(p).enumerate() {
        let Some(origin) = ring.0.first() else {
            continue;
        };
        let double_area: f64 = ring
            .lines()
            .map(|l| cross(l.start - *origin, l.end - *origin))
            .sum();
        // The outside is on the right of a counter-clockwise exterior ring.
        let to_right = if (double_area >= 0.0) == (i == 0) {
            radius
        } else {
            -radius
        };
        offset(&ring.0, to_right, true, out)?;
    }
    Ok(())
}

fn stroke(path: &LineString<f64>, radius: f64, out: &mut Vec<Line<f64>>) -> Result<(), GeoError> {
    let (Some(first), Some(last)) = (path.0.first(), path.0.last()) else {
        return Ok(());
    };
    if path.0.iter().all(|c| c == first) {
        arc(*first, Coord { x: radius, y: 0.0 }, 2.0 * PI, out);
        return check_segments(out);
    }
    offset(&path.0, radius, false, out)?;
    offset(&path.0, -radius, false, out)?;
    let second = path.0.iter().find(|c| *c != first);
    let next_to_last = path.0.iter().rfind(|c| *c != last);
    for (end, inwards) in [(first, second), (last, next_to_last)] {
        if let Some(inwards) = inwards {
            arc(*end, normal(*end, *inwards, radius), -PI, out);
        }
    }
    Ok(())
}

fn cross(a: Coord<f64>, b: Coord<f64>) -> f64 {
    a.x * b.y - a.y * b.x
}

/// The vector of length `length` that points to the right of the direction from `a` to `b`.
fn normal(a: Coord<f64>, b: Coord<f64>, length: f64) -> Coord<f64> {
    let d = b - a;
    let scale = length / d.x.hypot(d.y);
    Coord {
        x: d.y * scale,
        y: -d.x * scale,
    }
}

/// Adds the arc around `center` that starts at `center + from` and sweeps `angle`.
fn arc(center: Coord<f64>, from: Coord<f64>, angle: f64, out: &mut Vec<Line<f64>>) {
    let steps = (angle.abs() / 0.2).trunc().max(1.0);
    let mut start = center + from;
    for i in 1..=steps as usize {
        let (sin, cos) = (angle * i as f64 / steps).sin_cos();
        let turned = Coord {
            x: from.x * cos - from.y * sin,
            y: from.x * sin + from.y * cos,
        };
        let end = center + turned;
        out.push(Line::new(start, end));
        start = end;
    }
}

/// Adds the segments of `path` moved to their right by `distance` (to the left if it is
/// negative), with an arc at each outer corner. At an inner corner the two segments are
/// joined directly, or through the vertex if the path is `closed`; there the two halves
/// cancel out if the path is straight.
fn offset(
    path: &[Coord<f64>],
    distance: f64,
    closed: bool,
    out: &mut Vec<Line<f64>>,
) -> Result<(), GeoError> {
    let sides = || path.windows(2).filter(|w| w[0] != w[1]);
    let last = if closed { sides().next_back() } else { None };
    let mut previous = last.map(|w| (w[1] - w[0], normal(w[0], w[1], distance)));
    for w in sides() {
        let (direction, n) = (w[1] - w[0], normal(w[0], w[1], distance));
        if let Some((before, m)) = previous {
            let turn = cross(before, direction);
            let along = before.x * direction.x + before.y * direction.y;
            if turn * distance > 0.0 {
                arc(w[0], m, turn.atan2(along), out);
            } else if turn == 0.0 && along < 0.0 {
                arc(w[0], m, PI.copysign(distance), out);
            } else if closed && turn.abs() > 1e-9 * along.abs() {
                out.extend([Line::new(w[0] + m, w[0]), Line::new(w[0], w[0] + n)]);
            } else {
                out.push(Line::new(w[0] + m, w[0] + n));
            }
        }
        out.push(Line::new(w[0] + n, w[1] + n));
        check_segments(out)?;
        previous = Some((direction, n));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use geo_types::{GeometryCollection, MultiLineString, MultiPoint};

    fn path(coords: &[(f64, f64)]) -> Vec<Line<f64>> {
        LineString::from(coords.to_vec()).lines().collect()
    }

    fn crossings(lines: Vec<Line<f64>>) -> usize {
        (0..100)
            .find(|max| check_up_to(*max, lines.clone()).is_ok())
            .unwrap()
    }

    #[test]
    fn only_pairs_that_split_a_segment_count() {
        let square = path(&[(0., 0.), (4., 0.), (4., 4.), (0., 4.), (0., 0.)]);
        assert_eq!(crossings(square.clone()), 0);
        let with = |other: &[(f64, f64)]| crossings([square.clone(), path(other)].concat());
        // The same segment, a neighbour with a shared side, a crossing, an overlap.
        assert_eq!(with(&[(4., 0.), (0., 0.)]), 0);
        assert_eq!(with(&[(4., 0.), (8., 0.), (8., 4.), (4., 4.)]), 0);
        assert_eq!(with(&[(2., -1.), (2., 5.)]), 2);
        assert_eq!(with(&[(1., 0.), (3., 0.)]), 1);
        // A line that crosses itself, and one next to a side by less than a grid step.
        assert_eq!(
            crossings(path(&[(0., 0.), (4., 4.), (4., 0.), (0., 4.)])),
            1
        );
        assert_eq!(with(&[(1., 1e-12), (3., 1e-12)]), 1);
    }

    #[test]
    fn near_vertices_are_shared_between_operands_that_touch() {
        let ring = |coords: &[(f64, f64)]| -> Vec<Coord<f64>> {
            coords.iter().map(|c| Coord::from(*c)).collect()
        };
        // Two cells below the top of `b`, and next to one of its own edges.
        let a = ring(&[
            (0., 0.),
            (9000., 0.),
            (9000., 1000.),
            (4000., 998.),
            (0., 1000.),
        ]);
        let b = ring(&[(0., 1000.), (9000., 1000.), (9000., 5000.)]);
        let mut both = [vec![a.clone()], vec![b.clone()]];
        share_near_vertices(&mut both, [true; 2]).unwrap();
        assert_eq!(both[0][0], a);
        let through = [b[0], a[3], b[1], b[2]];
        assert_eq!(both[1], [through.to_vec()]);
        // The path does not depend on the direction.
        let reversed: Vec<_> = b.iter().rev().copied().collect();
        let mut both = [vec![a.clone()], vec![reversed]];
        share_near_vertices(&mut both, [true; 2]).unwrap();
        assert_eq!(both[1], [through.iter().rev().copied().collect::<Vec<_>>()]);
        // An operand on its own keeps parts of any thickness.
        let thin = ring(&[(0., 0.), (9000., 0.), (4000., 1.)]);
        let mut apart = [vec![thin.clone()], vec![b]];
        share_near_vertices(&mut apart, [true; 2]).unwrap();
        assert_eq!(apart[0][0], thin);
    }

    #[test]
    fn near_vertices_are_limited() {
        // `n` strokes of one operand next to each other, and `n` vertices of the other
        // next to all of them.
        let shared = |n: i32| {
            let strokes = (0..n).map(|i| (f64::from(i % 2) * 1e9 + f64::from(i), 0.));
            let along = (0..n).map(|i| (1e6 + f64::from(i) * 1e3, f64::from(i % 2)));
            let rings = |path: Vec<(f64, f64)>| vec![path.into_iter().map(Coord::from).collect()];
            share_near_vertices(
                &mut [rings(strokes.collect()), rings(along.collect())],
                [true; 2],
            )
        };
        assert!(shared(50).is_ok());
        assert!(shared(600).is_err());
        // One edge, repeated `n` times, with `n` vertices of the other operand next to it.
        let repeated = |n: i32| {
            let there_and_back = (0..2 * n).map(|i| (f64::from(i % 2) * 1e9, 0.));
            let along = (1..=n).map(|i| (f64::from(i) * 1e5, f64::from(i % 2)));
            let a = there_and_back.chain([(5e8, -1e9)]).map(Coord::from);
            let b = along.chain([(5e8, 1e9)]).map(Coord::from);
            share_near_vertices(&mut [vec![a.collect()], vec![b.collect()]], [true; 2])
        };
        assert!(repeated(50).is_ok());
        assert!(repeated(1_000).is_err());
    }

    #[test]
    fn relation_nodes_are_crossings_and_touches() {
        // Enough segments elsewhere that the pairs are counted.
        let far = path(&(0..600).map(|i| (f64::from(i), 99.)).collect::<Vec<_>>());
        let square = path(&[(0., 0.), (4., 0.), (4., 4.), (0., 4.), (0., 0.)]);
        let nodes = |other: &[(f64, f64)], same: bool| {
            let lines = [far.clone(), square.clone(), path(other)].concat();
            let of_a = far.len() + if same { lines.len() } else { square.len() };
            count_nodes(&lines, of_a).unwrap()
        };
        for (other, one_operand, two_operands) in [
            // The same segment, a neighbour with a shared side, two crossings.
            (&[(4., 0.), (0., 0.)][..], 0, 0),
            (&[(4., 0.), (8., 0.), (8., 4.), (4., 4.)], 0, 0),
            (&[(2., -1.), (2., 5.)], 2, 0),
            // An end on a side, and an overlap.
            (&[(2., 1.), (2., 0.)], 1, 1),
            (&[(1., 0.), (3., 0.)], 1, 1),
        ] {
            assert_eq!(nodes(other, true), one_operand, "{other:?}");
            assert_eq!(nodes(other, false), two_operands, "{other:?}");
        }
    }

    #[test]
    fn nearest_equals_the_distance_of_geo() {
        let ring = |n: u32, x: f64, y: f64, radius: f64| {
            LineString::from_iter((0..=n).map(|i| {
                let t = f64::from(i % n) / f64::from(n) * 2.0 * PI;
                let r = radius * (1.0 + 0.1 * (7.0 * t + x).sin() + 0.02 * (61.0 * t).sin());
                (x + r * t.cos(), y + r * t.sin())
            }))
        };
        let part = |n, x, y| Polygon::new(ring(n, x, y, 0.3), vec![ring(n, x, y, 0.1)]);
        let path = |n: u32, y: f64| {
            let wave = move |x: f64| (x, y + 0.3 * (x * 3.0).sin());
            LineString::from_iter((0..n).map(|i| wave(f64::from(i) * 0.013)))
        };
        let points = MultiPoint::from(path(40, 1.1).0);
        let shapes: Vec<Geometry<f64>> = vec![
            ring(300, 0.0, 0.0, 9.0).into(),
            Polygon::new(ring(300, 0.0, 0.0, 9.0), vec![ring(200, 0.0, 0.0, 6.0)]).into(),
            part(100, 20.0, 3.0).into(),
            MultiPolygon(vec![part(50, 1.0, 2.0), part(70, -2.0, 2.5)]).into(),
            path(400, 0.0).into(),
            path(150, 0.01).into(),
            MultiLineString(vec![path(100, -1.0), path(200, -1.5)]).into(),
            points.clone().into(),
            Geometry::GeometryCollection(GeometryCollection(vec![
                points.into(),
                part(30, 0.5, -3.0).into(),
                Line::new((0.0, 4.0), (0.5, 4.5)).into(),
            ])),
            Point::new(0.7, 0.8).into(),
        ];
        let mut compared = 0;
        for a in &shapes {
            for b in shapes.iter().filter(|b| !a.intersects(*b)) {
                let expected = crate::geof::euclidean_distance(a, b);
                assert_eq!(nearest(a, b, usize::MAX).unwrap(), expected);
                compared += 1;
            }
        }
        assert!(compared > 50, "{compared}");
        assert!(nearest(&shapes[0], &shapes[2], 1_000).is_err());
    }

    #[test]
    fn buffer_outline_surrounds_the_path() {
        let line: Geometry<f64> = LineString::from(vec![(0., 0.), (4., 0.), (4., 4.)]).into();
        let mut out = Vec::new();
        buffer_lines(&line, 1.0, &mut out).unwrap();
        let bounds =
            |f: fn(f64, f64) -> f64, v: fn(&Line<f64>) -> f64| out.iter().map(v).reduce(f).unwrap();
        assert!((bounds(f64::min, |l| l.start.x) + 1.0).abs() < 0.02);
        assert!((bounds(f64::max, |l| l.start.x) - 5.0).abs() < 1e-9);
        assert!((bounds(f64::min, |l| l.start.y) + 1.0).abs() < 1e-9);
        assert!((bounds(f64::max, |l| l.start.y) - 5.0).abs() < 0.02);
        // The right-hand corner is rounded, and nothing is farther than the radius.
        assert!(out
            .iter()
            .all(|l| (l.start.x - 4.0).max(0.0).hypot(l.start.y.min(0.0)) < 1.0 + 1e-9));
    }
}
