//! The `geof:` function namespace (GeoSPARQL 1.0 §8.7 / 1.1 §10).
//!
//! Implemented over [`GeoGeometry`] values:
//!
//! - [`distance`] — `geof:distance(geom1, geom2, units)`. Units are selected
//!   by IRI ([`Unit::from_iri`]). Metric units on geographic-CRS geometries
//!   use the haversine great-circle distance (exact for point/point and
//!   point/geometry via the spherical closest point; for two EXTENDED geometries
//!   uses vertex-`HaversineClosestPoint` iteration — see [`distance_meters`]).
//!   sq-lk3aw.3
//! - the eight simple-features relations (`geof:sfEquals`, `sfDisjoint`,
//!   `sfIntersects`, `sfTouches`, `sfCrosses`, `sfWithin`, `sfContains`,
//!   `sfOverlaps`) — DE-9IM intersection matrices via `geo`'s `Relate` — plus
//!   the generic [`relate`] (`geof:relate`, arbitrary DE-9IM pattern) and the
//!   Egenhofer (`geof:eh*`) and RCC8 (`geof:rcc8*`) families (the GeoSPARQL
//!   1.0 Req 25/26 matrix patterns over the same machinery).
//! - [`envelope`] / [`boundary`] / [`convex_hull`] — `geof:envelope`,
//!   `geof:boundary`, `geof:convexHull` — [`simplify`] (`geof:simplify`,
//!   Douglas–Peucker), and [`buffer`] (`geof:buffer`, geo 0.33's `Buffer`;
//!   metric radii via a local equirectangular frame).
//! - [`max_x`] / [`min_x`] / [`max_y`] / [`min_y`] — the bounding-box
//!   coordinates in the geometry's stored CRS.
//! - [`is_empty`] — `geof:isEmpty`, a unit-free geometry predicate.
//! - [`metric_area`] / [`metric_length`] / [`metric_perimeter`] and
//!   [`centroid`] — metric measurements and the mathematical centroid, using
//!   the same local equirectangular frame for geographic geometries.
//! - the set operations [`intersection`] / [`union`] / [`difference`] /
//!   [`sym_difference`] — point-set operations over `i_overlay` (polygon
//!   overlay) plus directly-implemented line/point cases: point-in/on
//!   tests, line∩line via `geo`'s `line_intersection`, and the 1-D
//!   set-subtraction cases (line−line / line−polygon and their symDifference)
//!   via `i_overlay`'s string-line clip + linear referencing — the gap `geo`'s
//!   polygon-only overlay leaves. The parts of a collection count one by one;
//!   see each function's docs and the skill for the operand matrix.
//!
//! The [`lex`] sub-module provides lexical-level WKT-string helpers for direct
//! use. `crate::registry::geof_registry` parses geometry literals and invokes
//! the typed functions in this module, so they run inside SPARQL FILTER/BIND via
//! `sparq_engine::query_with_functions` (default-on `engine` cargo feature).
//! (Code span, not an intra-doc link: `registry` is `engine`-gated, and this
//! module doc is compiled in the engine-less build too — a link would break
//! `--no-default-features` rustdoc. sq-wo5jw)

use crate::crossings::{
    check_buffer, check_clip, check_distance, check_overlay, check_relation, near_lines, overlay,
    planar_distance, ring_lines, share_near_vertices, sweep, GridRings,
};
use crate::literal::{in_range, Crs, GeoGeometry};
use crate::GeoError;
use geo::dimensions::Dimensions;
use geo::relate::IntersectionMatrix;
use geo::{
    Area, BoundingRect, Buffer, Centroid, Closest, Contains, ConvexHull, CoordsIter,
    Distance, Euclidean, HasDimensions, Haversine, HaversineClosestPoint, Intersects, Length,
    LineIntersection, MapCoords, Relate, Winding,
};
use geo_types::{
    Coord, Geometry, GeometryCollection, LineString, MultiLineString, MultiPoint, MultiPolygon,
    Point, Polygon, Rect,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Mean-Earth-radius metres per degree of arc (GRS80 mean radius 6 371 008.8 m,
/// the same sphere `geo`'s `Haversine` measures on): π·R/180.
const METERS_PER_DEGREE: f64 = std::f64::consts::PI * 6_371_008.8 / 180.0;

/// The local equirectangular metre frame shared by metric measurement and
/// buffering. Its latitude is the geometry bounding box's centre, matching
/// the crate's established `geof:buffer` convention. sq-lsp7k.18
#[derive(Debug, Clone, Copy)]
struct LocalMetricFrame {
    x_scale: f64,
}

impl LocalMetricFrame {
    fn for_geometry(g: &GeoGeometry, operation: &str) -> Result<Self, GeoError> {
        if !g.crs.is_geographic() {
            return Err(GeoError::NonGeographicCrs(g.crs.iri().to_string()));
        }
        let rect = g.geometry.bounding_rect().ok_or_else(|| {
            GeoError::Unsupported(format!("geof:{operation} of an empty geometry"))
        })?;
        let x_scale = METERS_PER_DEGREE * rect.center().y.to_radians().cos();
        if x_scale <= 0.0 {
            return Err(GeoError::Unsupported(format!(
                "geof:{operation} with metric units at the poles"
            )));
        }
        Ok(Self { x_scale })
    }

    fn project(self, geometry: &Geometry<f64>) -> Geometry<f64> {
        geometry.map_coords(|c| Coord {
            x: c.x * self.x_scale,
            y: c.y * METERS_PER_DEGREE,
        })
    }

    fn unproject_point(self, point: Point<f64>) -> Point<f64> {
        Point::new(point.x() / self.x_scale, point.y() / METERS_PER_DEGREE)
    }
}

/// A unit of measure accepted by `geof:distance`, selected by IRI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Metre,
    Kilometre,
    Mile,
    Degree,
    Radian,
}

impl Unit {
    /// Resolves a unit IRI: the OGC `uom:` registry entries plus the common
    /// QUDT aliases.
    pub fn from_iri(iri: &str) -> Result<Unit, GeoError> {
        match iri {
            "http://www.opengis.net/def/uom/OGC/1.0/metre" | "http://qudt.org/vocab/unit/M" => {
                Ok(Unit::Metre)
            }
            "http://www.opengis.net/def/uom/OGC/1.0/kilometre"
            | "http://qudt.org/vocab/unit/KiloM" => Ok(Unit::Kilometre),
            "http://qudt.org/vocab/unit/MI" => Ok(Unit::Mile),
            "http://www.opengis.net/def/uom/OGC/1.0/degree"
            | "http://qudt.org/vocab/unit/DEG" => Ok(Unit::Degree),
            "http://www.opengis.net/def/uom/OGC/1.0/radian"
            | "http://qudt.org/vocab/unit/RAD" => Ok(Unit::Radian),
            other => Err(GeoError::UnknownUnit(other.to_string())),
        }
    }

    /// Metres per 1.0 of this unit (metric units only); `None` for the angular
    /// units (degree/radian), whose distance is euclidean coordinate-space — a
    /// different metric the metre-keyed `GeoIndex` cannot bound (so the spatial
    /// pushdown declines them, see `provider`).
    pub(crate) fn meters_scale(self) -> Option<f64> {
        match self {
            Unit::Metre => Some(1.0),
            Unit::Kilometre => Some(1000.0),
            Unit::Mile => Some(1609.344),
            Unit::Degree | Unit::Radian => None,
        }
    }
}

/// Both arguments must be in the same coordinate space: the two geographic
/// CRSs (CRS84 / EPSG:4326) are mutually compatible because parsing
/// normalised them to long/lat; any other CRS must match exactly.
/// `pub(crate)` so the engine registry's prepared-relate path (sq-hq8t5)
/// applies the SAME compatibility rule before relating.
pub(crate) fn ensure_compatible(a: &GeoGeometry, b: &GeoGeometry) -> Result<(), GeoError> {
    let compatible = match (&a.crs, &b.crs) {
        (x, y) if x.is_geographic() && y.is_geographic() => true,
        (Crs::Other(x), Crs::Other(y)) => x == y,
        _ => false,
    };
    if compatible {
        Ok(())
    } else {
        Err(GeoError::CrsMismatch(a.crs.iri().to_string(), b.crs.iri().to_string()))
    }
}

/// Which paths [`without_short_paths`] rewrites. `geo` panics on them.
#[derive(Clone, Copy, PartialEq)]
enum ShortPaths {
    /// One-coordinate lines and exterior rings, and interior rings under two.
    ForDistance,
    /// Any ring of fewer than two coordinates.
    ForBuffer,
}

impl ShortPaths {
    fn has_line(self, line: &LineString<f64>) -> bool {
        self == ShortPaths::ForDistance && line.0.len() == 1
    }

    fn has_exterior(self, p: &Polygon<f64>) -> bool {
        p.exterior().0.len() == 1 || (self == ShortPaths::ForBuffer && p.exterior().0.is_empty())
    }

    fn has_polygon(self, p: &Polygon<f64>) -> bool {
        self.has_exterior(p)
            || (!p.exterior().0.is_empty() && p.interiors().iter().any(|r| r.0.len() < 2))
    }

    fn found_in(self, g: &Geometry<f64>) -> bool {
        match g {
            Geometry::LineString(line) => self.has_line(line),
            Geometry::MultiLineString(lines) => lines.iter().any(|line| self.has_line(line)),
            Geometry::Polygon(p) => self.has_polygon(p),
            Geometry::MultiPolygon(polygons) => polygons.iter().any(|p| self.has_polygon(p)),
            Geometry::GeometryCollection(parts) => parts.iter().any(|part| self.found_in(part)),
            _ => false,
        }
    }
}

/// Rewrites the lines and rings that WKT allows and `geo` does not handle: a line or an
/// exterior ring becomes its points, and an interior ring is dropped.
fn without_short_paths(g: &Geometry<f64>, kind: ShortPaths) -> Cow<'_, Geometry<f64>> {
    if !kind.found_in(g) {
        return Cow::Borrowed(g);
    }
    let points = |path: &LineString<f64>| Geometry::MultiPoint(path.points().collect());
    let rewrite = |part: Geometry<f64>| without_short_paths(&part, kind).into_owned();
    Cow::Owned(match g {
        Geometry::LineString(line) => points(line),
        Geometry::Polygon(p) if kind.has_exterior(p) => points(p.exterior()),
        Geometry::Polygon(p) => {
            let interiors = p.interiors().iter().filter(|ring| ring.0.len() >= 2).cloned();
            Geometry::Polygon(Polygon::new(p.exterior().clone(), interiors.collect()))
        }
        Geometry::MultiLineString(lines) => Geometry::GeometryCollection(
            lines.iter().map(|line| rewrite(line.clone().into())).collect(),
        ),
        Geometry::MultiPolygon(polygons) => Geometry::GeometryCollection(
            polygons.iter().map(|p| rewrite(p.clone().into())).collect(),
        ),
        Geometry::GeometryCollection(parts) => {
            Geometry::GeometryCollection(parts.iter().map(|part| rewrite(part.clone())).collect())
        }
        other => other.clone(),
    })
}

/// Euclidean coordinate-space distance between two geometries (degrees for
/// geographic CRSs). Dispatches one side so `geo`'s `Euclidean` pairwise
/// impls (every concrete type vs `&Geometry`) apply.
pub fn euclidean_distance(a: &Geometry<f64>, b: &Geometry<f64>) -> f64 {
    let a = without_short_paths(a, ShortPaths::ForDistance);
    let b = without_short_paths(b, ShortPaths::ForDistance);
    let b = b.as_ref();
    match a.as_ref() {
        Geometry::Point(g) => Euclidean.distance(g, b),
        Geometry::Line(g) => Euclidean.distance(g, b),
        Geometry::LineString(g) => Euclidean.distance(g, b),
        Geometry::Polygon(g) => Euclidean.distance(g, b),
        Geometry::MultiPoint(g) => Euclidean.distance(g, b),
        Geometry::MultiLineString(g) => Euclidean.distance(g, b),
        Geometry::MultiPolygon(g) => Euclidean.distance(g, b),
        Geometry::GeometryCollection(g) => Euclidean.distance(g, b),
        Geometry::Rect(g) => Euclidean.distance(g, b),
        Geometry::Triangle(g) => Euclidean.distance(g, b),
    }
}

/// `geo`'s haversine closest point, with the rings of a polygon that has holes taken one
/// at a time: `geo` panics when the distance to a hole is NaN, which rounding or a
/// latitude beyond the poles can cause.
fn haversine_closest(g: &Geometry<f64>, from: &Point<f64>) -> Closest<f64> {
    fn nearest(parts: impl Iterator<Item = Closest<f64>>, from: &Point<f64>) -> Closest<f64> {
        let mut best = (Closest::Indeterminate, f64::MAX);
        for part in parts {
            let Closest::SinglePoint(p) = part else { return part };
            let distance = Haversine.distance(p, *from);
            if distance < best.1 {
                best = (part, distance);
            }
        }
        best.0
    }
    fn polygon(p: &Polygon<f64>, from: &Point<f64>) -> Closest<f64> {
        if p.interiors().is_empty() {
            p.haversine_closest_point(from)
        } else if p.contains(from) {
            Closest::Intersection(*from)
        } else {
            let rings = std::iter::once(p.exterior()).chain(p.interiors());
            nearest(rings.map(|ring| ring.haversine_closest_point(from)), from)
        }
    }
    match g {
        Geometry::Polygon(p) => polygon(p, from),
        Geometry::MultiPolygon(polygons) => {
            nearest(polygons.iter().map(|p| polygon(p, from)), from)
        }
        Geometry::GeometryCollection(parts) => {
            nearest(parts.iter().map(|part| haversine_closest(part, from)), from)
        }
        _ => g.haversine_closest_point(from),
    }
}

/// Great-circle metres from a point to the nearest point of a geometry
/// (haversine on the GRS80 mean sphere; exact for points, spherical
/// closest-point for extended geometries).
pub fn point_to_geometry_meters(p: Point<f64>, g: &Geometry<f64>) -> Result<f64, GeoError> {
    let g = without_short_paths(g, ShortPaths::ForDistance);
    match haversine_closest(&g, &p) {
        Closest::Intersection(_) => Ok(0.0),
        Closest::SinglePoint(c) => Ok(Haversine.distance(p, c)),
        Closest::Indeterminate => Err(GeoError::Unsupported(
            "closest point is indeterminate (degenerate geometry)".to_string(),
        )),
    }
}

/// Great-circle metres between two geometries in a GEOGRAPHIC CRS (long/lat
/// degrees). Exact (haversine) when either side is a point; between two
/// extended geometries uses **vertex-`HaversineClosestPoint` iteration**
/// (sq-lk3aw.3): for each vertex of each geometry the haversine distance to
/// the nearest point on the other geometry is computed, and the minimum taken.
/// This resolves the prior equirectangular projection distortion for
/// continent-spanning extended↔extended pairs. Remaining approximation:
/// interior-of-segment↔interior-of-segment closest pairs (uncommon; bounded
/// by the vertex arc spacing on each side). Two very detailed geometries that do not
/// intersect are [`GeoError::Unsupported`].
pub fn distance_meters(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<f64, GeoError> {
    let a = without_short_paths(a, ShortPaths::ForDistance);
    let b = without_short_paths(b, ShortPaths::ForDistance);
    let (a, b) = (a.as_ref(), b.as_ref());
    if check_distance(a, b)? || a.intersects(b) {
        return Ok(0.0);
    }
    match (a, b) {
        (Geometry::Point(p), _) => point_to_geometry_meters(*p, b),
        (_, Geometry::Point(p)) => point_to_geometry_meters(*p, a),
        _ => {
            // sq-lk3aw.3: vertex-HaversineClosestPoint iteration,
            // replacing the local equirectangular approximation. For each vertex
            // of a, find the haversine distance to b via HaversineClosestPoint
            // (exact point-to-nearest-on-b); likewise for each vertex of b
            // against a. The minimum is exact when the closest pair involves at
            // least one vertex; interior-to-interior segment pairs are bounded
            // by vertex arc spacing (typically small for GeoSPARQL geometries).
            let mut min_dist = f64::INFINITY;
            for coord in a.coords_iter() {
                let p = Point::from(coord);
                match haversine_closest(b, &p) {
                    Closest::Intersection(_) => return Ok(0.0),
                    Closest::SinglePoint(c) => {
                        let d = Haversine.distance(p, c);
                        if d < min_dist {
                            min_dist = d;
                        }
                    }
                    Closest::Indeterminate => {}
                }
            }
            for coord in b.coords_iter() {
                let p = Point::from(coord);
                match haversine_closest(a, &p) {
                    Closest::Intersection(_) => return Ok(0.0),
                    Closest::SinglePoint(c) => {
                        let d = Haversine.distance(p, c);
                        if d < min_dist {
                            min_dist = d;
                        }
                    }
                    Closest::Indeterminate => {}
                }
            }
            if min_dist.is_infinite() {
                Err(GeoError::Unsupported("distance between empty geometries".to_string()))
            } else {
                Ok(min_dist)
            }
        }
    }
}

/// `geof:distance(geom1, geom2, units)`.
///
/// - Metric units ([`Unit::Metre`] / `Kilometre` / `Mile`) require a
///   geographic CRS and measure great-circle distance (see
///   [`distance_meters`]).
/// - [`Unit::Degree`] / [`Unit::Radian`] measure euclidean coordinate-space
///   distance (degrees of arc for geographic CRSs; raw coordinate units for
///   [`Crs::Other`]).
///
/// For two very detailed geometries that do not intersect it can be
/// [`GeoError::Unsupported`].
pub fn distance(a: &GeoGeometry, b: &GeoGeometry, unit: Unit) -> Result<f64, GeoError> {
    ensure_compatible(a, b)?;
    match unit.meters_scale() {
        Some(scale) => {
            if !a.crs.is_geographic() {
                return Err(GeoError::NonGeographicCrs(a.crs.iri().to_string()));
            }
            Ok(distance_meters(&a.geometry, &b.geometry)? / scale)
        }
        None => {
            let a = without_short_paths(&a.geometry, ShortPaths::ForDistance);
            let b = without_short_paths(&b.geometry, ShortPaths::ForDistance);
            let d = match planar_distance(&a, &b)? {
                Some(d) => d,
                None => euclidean_distance(&a, &b),
            };
            Ok(match unit {
                Unit::Radian => d.to_radians(),
                _ => d,
            })
        }
    }
}

// ---- Metric measurements + centroid ----------------------------------------------

/// `geof:metricArea(geom)` — planar area in square metres after projecting a
/// geographic geometry into the same local equirectangular frame as
/// [`buffer`]. Polygon holes are subtracted and multipolygon areas are summed.
/// Degenerate polygon rings return zero. The area of a collection is the sum over
/// its parts, where points and curves count nothing. A geometry without a surface
/// returns [`GeoError::Unsupported`] rather than a dimensionally-wrong number.
///
/// This is a local planar approximation. Distortion grows with geographic
/// extent and towards the poles. The deterministic acceptance oracle pins a
/// one-degree square near the equator to the analytic area within one percent.
pub fn metric_area(g: &GeoGeometry) -> Result<f64, GeoError> {
    fn has_surface(g: &Geometry<f64>) -> bool {
        match g {
            Geometry::GeometryCollection(parts) => parts.iter().any(has_surface),
            Geometry::Polygon(_)
            | Geometry::MultiPolygon(_)
            | Geometry::Rect(_)
            | Geometry::Triangle(_) => true,
            _ => false,
        }
    }
    if !has_surface(&g.geometry) {
        return Err(GeoError::Unsupported(format!(
            "geof:metricArea is undefined for {}",
            wkt_type_name(&g.geometry)
        )));
    }
    let frame = LocalMetricFrame::for_geometry(g, "metricArea")?;
    Ok(frame.project(&g.geometry).unsigned_area())
}

/// Returns the local-equirectangular length of the geometry's one-dimensional
/// components. Polygonal inputs include exterior and interior rings.
fn metric_length_for(g: &GeoGeometry, operation: &str) -> Result<f64, GeoError> {
    fn length(g: &Geometry<f64>) -> Option<f64> {
        let ring_length = |polygon: &Polygon<f64>| {
            Euclidean.length(polygon.exterior())
                + polygon
                    .interiors()
                    .iter()
                    .map(|ring| Euclidean.length(ring))
                    .sum::<f64>()
        };
        match g {
            Geometry::Line(line) => Some(Euclidean.length(line)),
            Geometry::LineString(line) => Some(Euclidean.length(line)),
            Geometry::MultiLineString(lines) => Some(Euclidean.length(lines)),
            Geometry::Polygon(polygon) => Some(ring_length(polygon)),
            Geometry::MultiPolygon(polygons) => Some(polygons.0.iter().map(ring_length).sum()),
            Geometry::Rect(rect) => Some(ring_length(&rect.to_polygon())),
            Geometry::Triangle(triangle) => Some(ring_length(&triangle.to_polygon())),
            // The sum over the parts that have a length.
            Geometry::GeometryCollection(parts) => parts
                .iter()
                .filter_map(length)
                .reduce(|sum, part| sum + part),
            Geometry::Point(_) | Geometry::MultiPoint(_) => None,
        }
    }
    let frame = LocalMetricFrame::for_geometry(g, operation)?;
    length(&frame.project(&g.geometry)).ok_or_else(|| {
        GeoError::Unsupported(format!(
            "geof:{operation} is undefined for {}",
            wkt_type_name(&g.geometry)
        ))
    })
}

/// `geof:metricLength(geom)` — length in metres of a curve, or the boundary
/// length of an areal geometry, in the local equirectangular frame. A
/// `LineString` is measured as the sum of its segment lengths; the equatorial
/// two-point acceptance oracle agrees with the haversine distance to floating-
/// point tolerance.
pub fn metric_length(g: &GeoGeometry) -> Result<f64, GeoError> {
    metric_length_for(g, "metricLength")
}

/// `geof:metricPerimeter(geom)` — perimeter in metres. For areal geometries
/// this is the sum of the exterior and interior ring lengths; for curve
/// geometries it is equivalent to [`metric_length`].
pub fn metric_perimeter(g: &GeoGeometry) -> Result<f64, GeoError> {
    metric_length_for(g, "metricPerimeter")
}

/// `geof:centroid(geom)` — the mathematical centroid as a point in the input
/// geometry's CRS. Geographic geometries are projected to the local metric
/// frame for the calculation and then unprojected; other CRSs are evaluated in
/// their coordinate space. Empty geometries return [`GeoError::Unsupported`].
pub fn centroid(g: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    let point = if g.crs.is_geographic() {
        let frame = LocalMetricFrame::for_geometry(g, "centroid")?;
        let projected = frame.project(&g.geometry);
        frame.unproject_point(projected.centroid().ok_or_else(|| {
            GeoError::Unsupported("geof:centroid of an empty geometry".to_string())
        })?)
    } else {
        g.geometry.centroid().ok_or_else(|| {
            GeoError::Unsupported("geof:centroid of an empty geometry".to_string())
        })?
    };
    GeoGeometry { crs: g.crs.clone(), geometry: Geometry::Point(point) }.checked()
}

// ---- Simple-features relations (DE-9IM via geo's Relate) -------------------------

macro_rules! sf_relation {
    ($(#[$doc:meta])* $name:ident, $pred:ident) => {
        $(#[$doc])*
        pub fn $name(a: &GeoGeometry, b: &GeoGeometry) -> Result<bool, GeoError> {
            ensure_compatible(a, b)?;
            check_relation(&a.geometry, &b.geometry)?;
            Ok(a.geometry.relate(&b.geometry).$pred())
        }
    };
}

sf_relation!(
    /// `geof:sfEquals` — topologically equal (same point set).
    sf_equals, is_equal_topo
);
sf_relation!(
    /// `geof:sfDisjoint` — no points in common.
    sf_disjoint, is_disjoint
);
sf_relation!(
    /// `geof:sfIntersects` — at least one point in common.
    sf_intersects, is_intersects
);
sf_relation!(
    /// `geof:sfTouches` — boundaries touch, interiors do not intersect.
    sf_touches, is_touches
);
sf_relation!(
    /// `geof:sfCrosses` — interiors intersect with lower-dimensional result.
    sf_crosses, is_crosses
);
sf_relation!(
    /// `geof:sfWithin` — `a` lies in the interior+boundary of `b`.
    sf_within, is_within
);
sf_relation!(
    /// `geof:sfContains` — `b` lies in the interior+boundary of `a` (and
    /// their interiors intersect).
    sf_contains, is_contains
);
sf_relation!(
    /// `geof:sfOverlaps` — same dimension, interiors intersect, neither
    /// contains the other.
    sf_overlaps, is_overlaps
);

// ---- Generic DE-9IM + Egenhofer / RCC8 relation families ---------------------------

/// `geof:relate` — generic DE-9IM pattern test (GeoSPARQL 1.0 §9 / Simple
/// Features `Relate`): `true` iff the intersection matrix of `a` against `b`
/// matches `pattern` (nine of `T` / `F` / `*` / `0` / `1` / `2`).
pub fn relate(a: &GeoGeometry, b: &GeoGeometry, pattern: &str) -> Result<bool, GeoError> {
    ensure_compatible(a, b)?;
    check_relation(&a.geometry, &b.geometry)?;
    a.geometry
        .relate(&b.geometry)
        .matches(pattern)
        .map_err(|e| GeoError::Parse(format!("invalid DE-9IM pattern {pattern:?}: {e}")))
}

/// `true` iff `matrix` matches ANY of `patterns` — the spec defines some
/// relations as a disjunction of matrices. `pub(crate)` so the engine
/// registry's prepared-relate path (sq-hq8t5) evaluates the SAME disjunction
/// over a matrix it computed from a cached prepared side.
pub(crate) fn matrix_matches_any(matrix: &IntersectionMatrix, patterns: &[&str]) -> bool {
    // Patterns are compile-time constants below — a failure is a crate bug.
    patterns.iter().any(|p| matrix.matches(p).expect("valid built-in DE-9IM pattern"))
}

/// GeoSPARQL 1.0 Table 3 restricts RCC8 relations to area–area operands.
pub(crate) fn rcc8_applies(a: &GeoGeometry, b: &GeoGeometry) -> bool {
    a.geometry.dimensions() == Dimensions::TwoDimensional
        && b.geometry.dimensions() == Dimensions::TwoDimensional
}

macro_rules! de9im_relation {
    ($(#[$doc:meta])* $name:ident, $patterns:ident, [$($pattern:literal),+] $(, $applies:ident)?) => {
        /// The GeoSPARQL DE-9IM matrix pattern disjunction defining the
        /// relation of the same name. `pub(crate)` so the engine registry's
        /// prepared-relate path (sq-hq8t5) tests the SAME spec matrices —
        /// this const and the public function below are the single source
        /// of truth.
        pub(crate) const $patterns: &[&str] = &[$($pattern),+];
        $(#[$doc])*
        pub fn $name(a: &GeoGeometry, b: &GeoGeometry) -> Result<bool, GeoError> {
            ensure_compatible(a, b)?;
            $(if !$applies(a, b) {
                return Ok(false);
            })?
            check_relation(&a.geometry, &b.geometry)?;
            Ok(matrix_matches_any(&a.geometry.relate(&b.geometry), $patterns))
        }
    };
}

// The Egenhofer relation family (GeoSPARQL 1.0 Req 25 / 1.1 §9 — the standard
// DE-9IM matrix patterns for each relation).
de9im_relation!(
    /// `geof:ehEquals` — Egenhofer equal.
    eh_equals, EH_EQUALS_PATTERNS, ["TFFFTFFFT"]
);
de9im_relation!(
    /// `geof:ehDisjoint` — Egenhofer disjoint.
    eh_disjoint, EH_DISJOINT_PATTERNS, ["FF*FF****"]
);
de9im_relation!(
    /// `geof:ehMeet` — Egenhofer meet (boundaries in contact, interiors not).
    eh_meet, EH_MEET_PATTERNS, ["FT*******", "F**T*****", "F***T****"]
);
de9im_relation!(
    /// `geof:ehOverlap` — Egenhofer overlap.
    eh_overlap, EH_OVERLAP_PATTERNS, ["T*T***T**"]
);
de9im_relation!(
    /// `geof:ehCovers` — Egenhofer covers.
    eh_covers, EH_COVERS_PATTERNS, ["T*TFT*FF*"]
);
de9im_relation!(
    /// `geof:ehCoveredBy` — Egenhofer coveredBy.
    eh_covered_by, EH_COVERED_BY_PATTERNS, ["TFF*TFT**"]
);
de9im_relation!(
    /// `geof:ehInside` — Egenhofer inside.
    eh_inside, EH_INSIDE_PATTERNS, ["TFF*FFT**"]
);
de9im_relation!(
    /// `geof:ehContains` — Egenhofer contains.
    eh_contains, EH_CONTAINS_PATTERNS, ["T*TFF*FF*"]
);

// The RCC8 relation family (GeoSPARQL 1.0 Req 26 / 1.1 §9). RCC8 is defined
// over regions (two-dimensional geometries); the matrices below are the spec's.
de9im_relation!(
    /// `geof:rcc8eq` — equal.
    rcc8_eq, RCC8_EQ_PATTERNS, ["TFFFTFFFT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8dc` — disconnected.
    rcc8_dc, RCC8_DC_PATTERNS, ["FFTFFTTTT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8ec` — externally connected (boundaries touch).
    rcc8_ec, RCC8_EC_PATTERNS, ["FFTFTTTTT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8po` — partially overlapping.
    rcc8_po, RCC8_PO_PATTERNS, ["TTTTTTTTT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8tppi` — tangential proper part inverse.
    rcc8_tppi, RCC8_TPPI_PATTERNS, ["TTTFTTFFT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8tpp` — tangential proper part.
    rcc8_tpp, RCC8_TPP_PATTERNS, ["TFFTTFTTT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8ntpp` — non-tangential proper part.
    rcc8_ntpp, RCC8_NTPP_PATTERNS, ["TFFTFFTTT"], rcc8_applies
);
de9im_relation!(
    /// `geof:rcc8ntppi` — non-tangential proper part inverse.
    rcc8_ntppi, RCC8_NTPPI_PATTERNS, ["TTTFFTFFT"], rcc8_applies
);

// ---- Envelope and bounding-coordinate functions -----------------------------------

/// `geof:isEmpty` — whether the geometry is the empty set.
///
/// This predicate is pure geometry introspection and does not depend on the
/// geometry's CRS or any unit convention. sq-lc2io
pub fn is_empty(g: &GeoGeometry) -> Result<bool, GeoError> {
    Ok(g.geometry.is_empty())
}

fn bounding_box(g: &GeoGeometry) -> Result<geo_types::Rect<f64>, GeoError> {
    g.geometry
        .bounding_rect()
        .ok_or_else(|| GeoError::Unsupported("empty geometry has no bounding box".to_string()))
}

/// `geof:maxX` — the maximum X (easting or longitude) of the geometry's
/// envelope in its stored CRS.
///
/// Empty geometries return [`GeoError::Unsupported`]. No reprojection is
/// performed.
pub fn max_x(g: &GeoGeometry) -> Result<f64, GeoError> {
    Ok(bounding_box(g)?.max().x)
}

/// `geof:minX` — the minimum X (easting or longitude) of the geometry's
/// envelope in its stored CRS.
///
/// Empty geometries return [`GeoError::Unsupported`]. No reprojection is
/// performed.
pub fn min_x(g: &GeoGeometry) -> Result<f64, GeoError> {
    Ok(bounding_box(g)?.min().x)
}

/// `geof:maxY` — the maximum Y (northing or latitude) of the geometry's
/// envelope in its stored CRS.
///
/// Empty geometries return [`GeoError::Unsupported`]. No reprojection is
/// performed.
pub fn max_y(g: &GeoGeometry) -> Result<f64, GeoError> {
    Ok(bounding_box(g)?.max().y)
}

/// `geof:minY` — the minimum Y (northing or latitude) of the geometry's
/// envelope in its stored CRS.
///
/// Empty geometries return [`GeoError::Unsupported`]. No reprojection is
/// performed.
pub fn min_y(g: &GeoGeometry) -> Result<f64, GeoError> {
    Ok(bounding_box(g)?.min().y)
}

// ---- Geometry-producing functions -------------------------------------------------

/// `geof:envelope` — the minimum bounding rectangle, as a polygon (degenerate
/// for points / vertical / horizontal inputs, matching the spec's "envelope").
pub fn envelope(g: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    let rect = g
        .geometry
        .bounding_rect()
        .ok_or_else(|| GeoError::Unsupported("empty geometry has no envelope".to_string()))?;
    Ok(GeoGeometry { crs: g.crs.clone(), geometry: Geometry::Polygon(rect.to_polygon()) })
}

/// `geof:convexHull` — the convex hull of the geometry's coordinates: a polygon, or the
/// segment around points in a line, or the point if there is only one.
pub fn convex_hull(g: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    if g.geometry.coords_count() == 0 {
        return Err(GeoError::Unsupported("empty geometry has no convex hull".to_string()));
    }
    let points: MultiPoint<f64> = g.geometry.coords_iter().map(Point::from).collect();
    let hull = points.convex_hull();
    let geometry = match hull.exterior().0[..] {
        [a, b, ..] if a == b => Geometry::Point(Point(a)),
        // There and back.
        [a, b, c] if a == c => Geometry::LineString(LineString(vec![a, b])),
        _ => Geometry::Polygon(hull),
    };
    Ok(GeoGeometry {
        crs: g.crs.clone(),
        geometry,
    })
}

/// `geof:simplify(geom, tolerance)` — Ramer–Douglas–Peucker simplification in
/// the input CRS's coordinate space. The result preserves the CRS and retains
/// only vertices from the input. As with `geo`'s `Simplify` implementation,
/// polygon simplification is not topology-preserving and can produce an invalid
/// polygon.
///
/// A non-positive tolerance returns `g` unchanged. Points, multipoints, and a
/// two-vertex [`geo_types::Line`] are also unchanged because they have no
/// removable vertices. `LineString`, `MultiLineString`, `Polygon`, and
/// `MultiPolygon` give the same result as `geo`'s Douglas–Peucker implementation,
/// which recurses once per vertex in the worst case.
/// Rectangles, triangles, and geometry collections return
/// [`GeoError::Unsupported`] because `geo` does not implement `Simplify` for
/// those types. A positive tolerance must be finite. sq-lsp7k.23
pub fn simplify(g: &GeoGeometry, tolerance: f64) -> Result<GeoGeometry, GeoError> {
    if tolerance <= 0.0 {
        return Ok(g.clone());
    }
    if !tolerance.is_finite() {
        return Err(GeoError::Unsupported(
            "geof:simplify requires a finite tolerance".to_string(),
        ));
    }

    let mut steps = MAX_SIMPLIFY_STEPS;
    let mut path = |line: &_, min_len| simplify_path(line, tolerance, min_len, &mut steps);
    let mut polygon = |p: &Polygon<f64>| {
        let interiors = p.interiors().iter().map(|ring| path(ring, 4));
        let interiors = interiors.collect::<Result<_, _>>()?;
        Ok::<_, GeoError>(Polygon::new(path(p.exterior(), 4)?, interiors))
    };
    let geometry = match &g.geometry {
        Geometry::Point(_) | Geometry::MultiPoint(_) | Geometry::Line(_) => g.geometry.clone(),
        Geometry::LineString(line) => Geometry::LineString(path(line, 2)?),
        Geometry::MultiLineString(lines) => Geometry::MultiLineString(MultiLineString(
            lines.iter().map(|line| path(line, 2)).collect::<Result<_, _>>()?,
        )),
        Geometry::Polygon(p) => Geometry::Polygon(polygon(p)?),
        Geometry::MultiPolygon(polygons) => Geometry::MultiPolygon(MultiPolygon(
            polygons.iter().map(polygon).collect::<Result<_, _>>()?,
        )),
        other => {
            return Err(GeoError::Unsupported(format!(
                "geof:simplify is undefined for {}",
                wkt_type_name(other)
            )))
        }
    };
    Ok(GeoGeometry {
        crs: g.crs.clone(),
        geometry,
    })
}

/// The most vertices [`simplify`] visits, over all of its passes.
const MAX_SIMPLIFY_STEPS: usize = 200_000_000;

/// Ramer–Douglas–Peucker over one path, with a work list in place of recursion. A span
/// is left whole when dropping its inner vertices would leave fewer than `min_len`. The
/// vertices visited are taken off `steps`.
fn simplify_path(
    path: &LineString<f64>,
    tolerance: f64,
    min_len: usize,
    steps: &mut usize,
) -> Result<LineString<f64>, GeoError> {
    let coords = &path.0;
    if coords.len() <= 2 {
        return Ok(path.clone());
    }
    let mut remaining = coords.len();
    let mut out = Vec::new();
    // Inclusive index spans, the leftmost on top. Each emits all but its last vertex.
    let mut spans = vec![(0, coords.len() - 1)];
    while let Some((first, last)) = spans.pop() {
        *steps = steps.checked_sub(last - first).ok_or_else(|| {
            GeoError::Unsupported("geof:simplify of a geometry this complex".to_string())
        })?;
        let chord = Line::new(coords[first], coords[last]);
        let (mut farthest, mut distance) = (first, 0.0);
        for (i, coord) in coords.iter().enumerate().take(last).skip(first + 1) {
            let d = Euclidean.distance(*coord, &chord);
            if d >= distance {
                (farthest, distance) = (i, d);
            }
        }
        let inner = last - first - 1;
        if distance > tolerance {
            spans.push((farthest, last));
            spans.push((first, farthest));
        } else if inner == 0 || remaining - inner < min_len {
            out.extend_from_slice(&coords[first..last]);
        } else {
            remaining -= inner;
            out.push(coords[first]);
        }
    }
    out.push(coords[coords.len() - 1]);
    Ok(LineString(out))
}

/// `geof:boundary` — the simple-features boundary:
///
/// - points / multipoints: empty (an empty MULTIPOINT),
/// - curves: the end points appearing an ODD number of times (mod-2 rule;
///   closed curves have an empty boundary),
/// - surfaces: the exterior and interior rings as a LINESTRING or MULTILINESTRING,
/// - geometry collections: unsupported in v1 (heterogeneous boundary).
pub fn boundary(g: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    let geometry = boundary_geometry(&g.geometry)?;
    Ok(GeoGeometry { crs: g.crs.clone(), geometry })
}

fn boundary_geometry(g: &Geometry<f64>) -> Result<Geometry<f64>, GeoError> {
    /// Mod-2 endpoint rule over a set of curves.
    fn curve_boundary<'a>(curves: impl Iterator<Item = &'a LineString<f64>>) -> Geometry<f64> {
        let mut counts: Vec<(Coord<f64>, usize)> = Vec::new();
        let mut bump = |c: Coord<f64>| match counts.iter_mut().find(|(x, _)| *x == c) {
            Some((_, n)) => *n += 1,
            None => counts.push((c, 1)),
        };
        for ls in curves {
            if ls.0.len() < 2 || ls.is_closed() {
                continue;
            }
            bump(ls.0[0]);
            bump(*ls.0.last().unwrap());
        }
        let pts: Vec<Point<f64>> =
            counts.into_iter().filter(|(_, n)| n % 2 == 1).map(|(c, _)| Point::from(c)).collect();
        Geometry::MultiPoint(MultiPoint(pts))
    }

    fn rings(p: &Polygon<f64>) -> impl Iterator<Item = LineString<f64>> + '_ {
        std::iter::once(p.exterior())
            .chain(p.interiors())
            .filter(|ring| !ring.0.is_empty())
            .cloned()
    }

    Ok(match g {
        Geometry::Point(_) | Geometry::MultiPoint(_) => Geometry::MultiPoint(MultiPoint(vec![])),
        Geometry::Line(l) => {
            Geometry::MultiPoint(MultiPoint(vec![l.start_point(), l.end_point()]))
        }
        Geometry::LineString(ls) => curve_boundary(std::iter::once(ls)),
        Geometry::MultiLineString(mls) => curve_boundary(mls.0.iter()),
        Geometry::Polygon(p) => collect_lines(rings(p).collect()),
        Geometry::MultiPolygon(mp) => collect_lines(mp.0.iter().flat_map(rings).collect()),
        Geometry::Rect(r) => boundary_geometry(&Geometry::Polygon(r.to_polygon()))?,
        Geometry::Triangle(t) => boundary_geometry(&Geometry::Polygon(t.to_polygon()))?,
        Geometry::GeometryCollection(_) => {
            return Err(GeoError::Unsupported(
                "geof:boundary of a GEOMETRYCOLLECTION".to_string(),
            ))
        }
    })
}

// ---- Set operations (GeoSPARQL §10.x point-set ops) -------------------------------
//
// GeoSPARQL defines `geof:intersection` / `union` / `difference` /
// `symDifference` as the set-theoretic operations on the geometries' point
// sets, returning the result geometry. `Layers` takes each operand apart into
// points, curves and surfaces, so that collections need no cases of their own:
//
//   * surface with surface, and curve with surface — `i_overlay` on an integer
//     `Lattice` that holds decimal ordinates exactly. Overlays keep collinear
//     nodes, so adjacent results can share the vertices along their boundaries.
//     An overlay only returns parts of the higher dimension; the edges and
//     corners where the operands merely touch are read off the shared vertices.
//   * curve − curve — `i_overlay`'s string overlay clips lines only against
//     CLOSED shapes, so the collinear-overlap parameter intervals of `b` are
//     subtracted from each segment of `a` (linear referencing). Crossing points
//     are measure-zero and so do not change a 1-D point set.
//   * curve ∩ curve — `geo`'s `line_intersection`, segment by segment.
//
// See the operand matrix in `skills/geosparql/SKILL.md`.

use geo::line_intersection::line_intersection;
use geo_types::Line;

use i_overlay::core::fill_rule::FillRule;
use i_overlay::core::overlay::{IntOverlayOptions, Overlay, ShapeType};
use i_overlay::core::overlay_rule::OverlayRule;
use i_overlay::i_float::int::point::IntPoint;
use i_overlay::i_shape::int::shape::IntShapes;
use i_overlay::string::clip::ClipRule;
use i_overlay::string::overlay::StringOverlay;

/// Geometries taken apart by dimension, with all their surfaces united into one.
pub(crate) struct Layers {
    points: Vec<Coord<f64>>,
    lines: Vec<LineString<f64>>,
    surface: MultiPolygon<f64>,
}

impl Default for Layers {
    fn default() -> Self {
        Layers {
            points: Vec::new(),
            lines: Vec::new(),
            surface: MultiPolygon::empty(),
        }
    }
}

impl Layers {
    /// The union of `geometries`, without the empty ones. The parts of a collection count
    /// one by one.
    pub(crate) fn of<'a>(
        geometries: impl IntoIterator<Item = &'a Geometry<f64>>,
    ) -> Result<Self, GeoError> {
        fn flatten<'a>(g: &'a Geometry<f64>, out: &mut Vec<&'a Geometry<f64>>) {
            match g {
                Geometry::GeometryCollection(parts) => {
                    parts.iter().for_each(|part| flatten(part, out));
                }
                part if part.is_empty() => {}
                part => out.push(part),
            }
        }
        let mut parts = Vec::new();
        geometries.into_iter().for_each(|g| flatten(g, &mut parts));
        let surfaces: Vec<Surface> = parts
            .iter()
            .filter_map(|g| polygonal(g))
            .filter_map(|surface| Some((surface.bounding_rect()?, surface)))
            .collect();
        if surfaces.len() > 1 {
            check_overlay(surfaces.iter().flat_map(|(_, s)| ring_lines(s)).collect())?;
        }
        Ok(Layers {
            points: parts.iter().flat_map(|g| point_coords(g)).collect(),
            lines: parts.iter().flat_map(|g| line_strings(g)).collect(),
            surface: dissolve(surfaces)?.map_or_else(MultiPolygon::empty, |(_, surface)| surface),
        })
    }

    /// Which of the layers are not empty: points, curves, surfaces.
    fn present(&self) -> [bool; 3] {
        [
            !self.points.is_empty(),
            !self.lines.is_empty(),
            !self.surface.0.is_empty(),
        ]
    }

    /// The highest dimension of a layer that is not empty.
    fn dimension(&self) -> Option<u8> {
        (0..3).rev().find(|d| self.present()[usize::from(*d)])
    }

    /// The narrowest geometry with all layers, a collection if there are several.
    pub(crate) fn into_geometry(self) -> Option<Geometry<f64>> {
        let [points, lines, surface] = self.present();
        let mut kinds = Vec::new();
        if points {
            kinds.push(collect_points(self.points));
        }
        if lines {
            kinds.push(collect_lines(self.lines));
        }
        if surface {
            kinds.push(collect_polygons(self.surface));
        }
        match kinds.len() {
            0 | 1 => kinds.pop(),
            _ => Some(Geometry::GeometryCollection(GeometryCollection(kinds))),
        }
    }
}

type Surface = (Rect<f64>, MultiPolygon<f64>);

/// The union of `surfaces`, each with its bounding box. It unites neighbours first, so that
/// their shared edges are gone from the larger overlays.
fn dissolve(mut surfaces: Vec<Surface>) -> Result<Option<Surface>, GeoError> {
    if surfaces.len() < 2 {
        return Ok(surfaces.pop());
    }
    let centers = surfaces.iter().map(|(rect, _)| Point(rect.center()));
    let spread = centers.collect::<MultiPoint<f64>>().bounding_rect();
    let wide = spread.is_some_and(|r| r.width() > r.height());
    let key = |(rect, _): &Surface| {
        if wide {
            rect.center().x
        } else {
            rect.center().y
        }
    };
    let middle = surfaces.len() / 2;
    surfaces.select_nth_unstable_by(middle, |a, b| key(a).total_cmp(&key(b)));
    let high = surfaces.split_off(middle);
    Ok(match (dissolve(surfaces)?, dissolve(high)?) {
        (Some((r, mut a)), Some((s, b))) => {
            if r.intersects(&s) {
                a = polygon_overlay(&a, &b, OverlayRule::Union)?;
            } else {
                a.0.extend(b.0);
            }
            let corners = [r.min(), r.max(), s.min(), s.max()].map(Point);
            MultiPoint(corners.to_vec())
                .bounding_rect()
                .map(|rect| (rect, a))
        }
        (a, b) => a.or(b),
    })
}

/// The geometry as a multipolygon, if it is polygonal (POLYGON, MULTIPOLYGON,
/// or the rect/triangle shorthands). `None` for points, curves, collections.
fn polygonal(g: &Geometry<f64>) -> Option<MultiPolygon<f64>> {
    match g {
        Geometry::Polygon(p) => Some(MultiPolygon(vec![p.clone()])),
        Geometry::MultiPolygon(mp) => Some(mp.clone()),
        Geometry::Rect(r) => Some(MultiPolygon(vec![r.to_polygon()])),
        Geometry::Triangle(t) => Some(MultiPolygon(vec![t.to_polygon()])),
        _ => None,
    }
}

/// The WKT keyword for a geometry variant (for error messages).
fn wkt_type_name(g: &Geometry<f64>) -> &'static str {
    match g {
        Geometry::Point(_) => "POINT",
        Geometry::Line(_) | Geometry::LineString(_) => "LINESTRING",
        Geometry::Polygon(_) | Geometry::Rect(_) | Geometry::Triangle(_) => "POLYGON",
        Geometry::MultiPoint(_) => "MULTIPOINT",
        Geometry::MultiLineString(_) => "MULTILINESTRING",
        Geometry::MultiPolygon(_) => "MULTIPOLYGON",
        Geometry::GeometryCollection(_) => "GEOMETRYCOLLECTION",
    }
}

/// An empty geometry of the given dimension (geo-types has no empty Point /
/// LineString / Polygon, so 0/1 use the empty MULTI* and 2 the empty
/// MULTIPOLYGON — matching how the rest of the crate models emptiness).
fn empty_of_dimension(dim: u8) -> Geometry<f64> {
    match dim {
        0 => Geometry::MultiPoint(MultiPoint(vec![])),
        1 => Geometry::MultiLineString(MultiLineString(vec![])),
        _ => Geometry::MultiPolygon(MultiPolygon(vec![])),
    }
}

/// Every constituent [`Coord`] of a 0-dimensional operand (POINT / MULTIPOINT).
fn point_coords(g: &Geometry<f64>) -> Vec<Coord<f64>> {
    match g {
        Geometry::Point(p) => vec![p.0],
        Geometry::MultiPoint(mp) => mp.0.iter().map(|p| p.0).collect(),
        _ => Vec::new(),
    }
}

/// Every constituent [`LineString`] of a 1-dimensional operand. A bare `Line`
/// is promoted to a two-vertex `LineString`.
fn line_strings(g: &Geometry<f64>) -> Vec<LineString<f64>> {
    match g {
        Geometry::Line(l) => vec![LineString(vec![l.start, l.end])],
        Geometry::LineString(ls) => vec![ls.clone()],
        Geometry::MultiLineString(mls) => mls.0.clone(),
        _ => Vec::new(),
    }
}

/// Every segment of `lines`.
fn segments(lines: &[LineString<f64>]) -> Vec<Line<f64>> {
    lines.iter().flat_map(LineString::lines).collect()
}

/// Two coords equal within a tiny epsilon (intersection arithmetic rarely lands
/// on an exact bit pattern; we de-duplicate result points robustly).
fn coord_eq(a: Coord<f64>, b: Coord<f64>) -> bool {
    const EPS: f64 = 1e-12;
    (a.x - b.x).abs() <= EPS && (a.y - b.y).abs() <= EPS
}

/// Collect a MULTIPOINT result, de-duplicating coincident coords.
fn collect_points(coords: Vec<Coord<f64>>) -> Geometry<f64> {
    // Coords that `coord_eq` accepts fall in the same or in adjacent cells.
    let mut cells: HashMap<[u64; 2], Vec<Coord<f64>>> = HashMap::new();
    let cell = |v: f64, step: f64| (((v / 4e-12).floor() + step) + 0.0).to_bits();
    let mut out: Vec<Point<f64>> = Vec::new();
    for c in coords {
        let seen = [-1.0, 0.0, 1.0].iter().any(|dx| {
            [-1.0, 0.0, 1.0].iter().any(|dy| {
                cells
                    .get(&[cell(c.x, *dx), cell(c.y, *dy)])
                    .is_some_and(|near| near.iter().any(|p| coord_eq(*p, c)))
            })
        });
        if !seen {
            cells.entry([cell(c.x, 0.0), cell(c.y, 0.0)]).or_default().push(c);
            out.push(Point::from(c));
        }
    }
    Geometry::MultiPoint(MultiPoint(out))
}

/// Collect line pieces as the narrowest single 1-D geometry: a lone piece as a
/// LINESTRING, several as a MULTILINESTRING, an empty set as an empty
/// MULTILINESTRING.
fn collect_lines(lines: Vec<LineString<f64>>) -> Geometry<f64> {
    match lines.len() {
        0 => empty_of_dimension(1),
        1 => Geometry::LineString(lines.into_iter().next().unwrap()),
        _ => Geometry::MultiLineString(MultiLineString(lines)),
    }
}

fn collect_polygons(mut polygons: MultiPolygon<f64>) -> Geometry<f64> {
    if polygons.0.len() == 1 {
        Geometry::Polygon(polygons.0.pop().unwrap())
    } else {
        Geometry::MultiPolygon(polygons)
    }
}

/// Polygon × polygon set operation on an integer [`Lattice`]. An error if the operands
/// are above the limits in [`crate::crossings`].
///
/// The result is not validated. It can, rarely, be invalid, such as a hole that touches
/// itself where many edges almost coincide.
fn polygon_overlay(
    a: &MultiPolygon<f64>,
    b: &MultiPolygon<f64>,
    rule: OverlayRule,
) -> Result<MultiPolygon<f64>, GeoError> {
    let (lattice, operands) = on_lattice(a, b)?;
    Ok(lattice.polygons(overlay_rings(&operands, rule)?))
}

/// The rings of two surfaces on the lattice that holds them, ready for an overlay.
fn on_lattice(
    a: &MultiPolygon<f64>,
    b: &MultiPolygon<f64>,
) -> Result<(Lattice, [GridRings; 2]), GeoError> {
    check_overlay(ring_lines(a).chain(ring_lines(b)).collect())?;
    let lattice = Lattice::new(|| a.coords_iter().chain(b.coords_iter()));
    let mut operands = [a, b].map(|operand| lattice.rings(operand));
    share_near_vertices(&mut operands, [true; 2])?;
    Ok((lattice, operands))
}

fn overlay_rings(operands: &[GridRings; 2], rule: OverlayRule) -> Result<IntShapes, GeoError> {
    let mut operation = Overlay::new_custom(
        operands.iter().flatten().map(Vec::len).sum(),
        IntOverlayOptions {
            // A vertex of one part on another part's edge stays a vertex of
            // both, so the last-digit rounding of `f64` cannot separate them.
            preserve_output_collinear: true,
            ogc: true,
            ..Default::default()
        },
        Default::default(),
    );
    for (rings, role) in operands.iter().zip([ShapeType::Subject, ShapeType::Clip]) {
        for ring in rings {
            operation.add_path_iter(ring.iter().map(int_point), role);
        }
    }
    overlay(|| operation.overlay(rule, FillRule::EvenOdd))
}

fn int_point(cell: &Coord<f64>) -> IntPoint {
    IntPoint::new(cell.x as i32, cell.y as i32)
}

/// The points that two surfaces have in common. An overlay returns the surface among them.
/// The other points are where the operands touch from outside: edges that both have, with
/// the operands on opposite sides, and corners that both have.
fn common_to_surfaces(a: &MultiPolygon<f64>, b: &MultiPolygon<f64>) -> Result<Layers, GeoError> {
    let (lattice, operands) = on_lattice(a, b)?;
    let shapes = overlay_rings(&operands, OverlayRule::Intersect)?;

    let [of_a, of_b] = [0, 1].map(|i| operands[i].iter().flatten().map(int_point));
    let of_b: HashSet<_> = of_b.collect();
    let shared: HashSet<_> = of_a.filter(|p| of_b.contains(p)).collect();
    let mut found = Layers::default();
    if shared.is_empty() {
        found.surface = lattice.polygons(shapes);
        return Ok(found);
    }
    let [rings_a, rings_b] = [(a, &operands[0]), (b, &operands[1])].map(|(surface, rings)| {
        let holes = surface
            .iter()
            .flat_map(|p| std::iter::once(false).chain(p.interiors().iter().map(|_| true)));
        let rings = rings.iter().map(|ring| {
            let mut ring: Vec<_> = ring.iter().map(int_point).collect();
            ring.dedup();
            while ring.len() > 1 && ring.first() == ring.last() {
                ring.pop();
            }
            ring
        });
        rings.zip(holes).collect::<Vec<_>>()
    });
    // The edges between shared vertices, in the direction that has the surface on the left.
    let [edges_a, edges_b] = [&rings_a, &rings_b].map(|rings| {
        let mut edges = HashSet::new();
        for (ring, is_hole) in rings {
            let backwards = (doubled_area(ring) < 0) != *is_hole;
            let is_shared = |(p, q): &(_, _)| shared.contains(p) && shared.contains(q);
            for (p, q) in ring_edges(ring).filter(is_shared) {
                edges.insert(if backwards { (q, p) } else { (p, q) });
            }
        }
        edges
    });
    // An edge in both directions is inside its operand.
    let is_border = |edges: &HashSet<_>, p, q| edges.contains(&(p, q)) != edges.contains(&(q, p));
    let is_touched = |p: IntPoint, q: IntPoint| {
        is_border(&edges_a, p, q)
            && is_border(&edges_b, p, q)
            && edges_a.contains(&(p, q)) == edges_b.contains(&(q, p))
    };

    let mut covered: HashSet<IntPoint> = shapes.iter().flatten().flatten().copied().collect();
    for (ring, _) in &rings_a {
        let touched: Vec<_> = ring_edges(ring).map(|(p, q)| is_touched(p, q)).collect();
        // Start after a gap, so that no path is cut where the ring begins.
        let start = touched.iter().position(|t| !t).unwrap_or(0);
        let order: Vec<_> = (start..ring.len()).chain(0..start).collect();
        for run in order.split(|i| !touched[*i]).filter(|run| !run.is_empty()) {
            let ends = run.iter().map(|i| ring[(i + 1) % ring.len()]);
            let path: Vec<_> = std::iter::once(ring[run[0]]).chain(ends).collect();
            covered.extend(&path);
            found.lines.extend(lattice.path(&path));
        }
    }
    // Where both borders go straight on, they cross or have an edge in common. The overlay
    // leaves out such a vertex. `covered` also takes the corners that are found, so that
    // each comes once.
    let [straight_a, straight_b] = [&rings_a, &rings_b].map(|rings| {
        let vertices = rings.iter().flat_map(|(ring, _)| {
            let next = ring_edges(ring).cycle().skip(1);
            ring_edges(ring)
                .zip(next)
                .filter(|((p, q), (_, r))| shared.contains(q) && doubled_area(&[*p, *q, *r]) == 0)
        });
        vertices.map(|((_, q), _)| q).collect::<HashSet<_>>()
    });
    let corners = rings_a.iter().flat_map(|(ring, _)| ring).filter(|p| {
        shared.contains(p)
            && !(straight_a.contains(p) && straight_b.contains(p))
            && covered.insert(**p)
    });
    found.points = corners.map(|p| lattice.coord(*p)).collect();
    found.surface = lattice.polygons(shapes);
    Ok(found)
}

/// The edges of a closed ring without a closing vertex.
fn ring_edges(ring: &[IntPoint]) -> impl Iterator<Item = (IntPoint, IntPoint)> + Clone + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

/// Twice the area of a ring, positive if it is counter-clockwise.
fn doubled_area(ring: &[IntPoint]) -> i128 {
    let cross = |(p, q): (IntPoint, IntPoint)| {
        i128::from(p.x) * i128::from(q.y) - i128::from(p.y) * i128::from(q.x)
    };
    ring_edges(ring).map(cross).sum()
}

/// The integer grid of an overlay: `scale` cells per coordinate unit, and the cell in the
/// middle of the operands, from which the 32-bit cells of `i_overlay` are counted.
///
/// Decimal operands get a decimal lattice, if they span less than 2^31 units of their
/// last decimal place, and the largest ordinate has at most about 15 digits. It holds
/// each ordinate, and dividing by the scale returns exactly the `f64` that was read. It
/// has as many more decimal places as fit, so that a crossing at 0.6 is on it too.
/// Other operands get a binary lattice of 2^30 to 2^31 cells per extent, and their
/// ordinates move by up to half a cell.
struct Lattice {
    scale: f64,
    middle: Coord<f64>,
}

impl Lattice {
    /// The lattice for operands with these coordinates.
    fn new<I: Iterator<Item = Coord<f64>>>(coords: impl Fn() -> I) -> Self {
        /// Leaves decimal ordinates some bits of headroom over their `f64` rounding.
        const DECIMAL_BITS: i32 = 50;
        const HALF_EXTENT_BITS: i32 = 30;
        // `None` if both operands are empty.
        let rect = coords().map(Point).collect::<MultiPoint<f64>>().bounding_rect();
        let half = rect.map_or(0.0, |r| r.width().max(r.height()) / 2.0);
        // With all vertices in one place, any scale will do.
        let half = if half > 0.0 { half } else { 1.0 };
        let ordinates = || coords().flat_map(|c| [c.x, c.y]);
        let largest = ordinates().fold(half, |max, v| max.max(v.abs()));

        let mut decimals = 1.0;
        let is_decimal = ordinates().all(|v| loop {
            // Powers of ten are exact up to here.
            if half * decimals >= 2f64.powi(HALF_EXTENT_BITS)
                || largest * decimals >= 2f64.powi(DECIMAL_BITS)
                || decimals > 1e22
            {
                break false;
            }
            if (v * decimals).round() / decimals == v {
                break true;
            }
            decimals *= 10.0;
        });
        // The power of two that brings a positive `f64` just below `2^bits`.
        let fill = |v: f64, bits: i32| bits - 1 - ((v.to_bits() >> 52) as i32 - 1023);
        let scale = if is_decimal {
            while half * decimals * 10.0 < 2f64.powi(HALF_EXTENT_BITS)
                && largest * decimals * 10.0 < 2f64.powi(DECIMAL_BITS)
                && decimals < 1e22
            {
                decimals *= 10.0;
            }
            let by_extent = fill(half * decimals, HALF_EXTENT_BITS);
            decimals * 2f64.powi(by_extent.min(fill(largest * decimals, DECIMAL_BITS)))
        } else {
            2f64.powi(fill(half, HALF_EXTENT_BITS))
        };
        let mut lattice = Lattice { scale, middle: Coord::zero() };
        lattice.middle = rect.map_or(Coord::zero(), |r| lattice.cell(r.center()));
        lattice
    }

    fn cell(&self, c: Coord<f64>) -> Coord<f64> {
        Coord { x: (c.x * self.scale).round(), y: (c.y * self.scale).round() } - self.middle
    }

    fn coord(&self, cell: IntPoint) -> Coord<f64> {
        (Coord { x: f64::from(cell.x), y: f64::from(cell.y) } + self.middle) / self.scale
    }

    /// The rings of `polygons`, without their closing vertices.
    fn rings(&self, polygons: &MultiPolygon<f64>) -> GridRings {
        let rings = polygons
            .iter()
            .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors()));
        rings
            .map(|ring| ring.0.iter().skip(1).map(|c| self.cell(*c)).collect())
            .collect()
    }

    /// A path of at least two vertices.
    fn path(&self, path: &[IntPoint]) -> Option<LineString<f64>> {
        (path.len() > 1).then(|| path.iter().map(|p| self.coord(*p)).collect())
    }

    fn polygons(&self, shapes: IntShapes) -> MultiPolygon<f64> {
        let polygon = |shape: Vec<Vec<IntPoint>>| {
            let mut rings = shape
                .into_iter()
                .map(|ring| ring.into_iter().map(|p| self.coord(p)).collect());
            let shell = rings.next().expect("overlay shape has an exterior");
            let mut polygon = Polygon::new(shell, rings.collect());
            // The overlay can wind a hole that touches the shell either way.
            polygon.interiors_mut(|holes| holes.iter_mut().for_each(Winding::make_cw_winding));
            polygon
        };
        shapes.into_iter().map(polygon).collect()
    }
}

// ---- intersection -----------------------------------------------------------------

/// `geof:intersection` — the geometry of the points common to `a` and `b`.
///
/// The operands can be of any type, also collections:
///
/// - polygon ∩ polygon → the surface that they share, and the edges and corners where
///   they only touch,
/// - point ∩ anything → the point if it lies on the other geometry,
/// - line ∩ polygon → the portion(s) of the line inside-or-on the polygon, and the
///   points where it only touches the polygon,
/// - line ∩ line → the crossing points and any overlapping (collinear)
///   segments, per `geo`'s `line_intersection`.
///
/// The result is the narrowest geometry with all common points: a `MULTIPOINT`,
/// a (MULTI)LINESTRING or a (MULTI)POLYGON, or a `GEOMETRYCOLLECTION` if the
/// operands also touch outside the part of the highest dimension. It is empty if
/// they have no point in common. Result CRS follows the operands.
pub fn intersection(a: &GeoGeometry, b: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    ensure_compatible(a, b)?;
    let geometry = intersection_geometry(&a.geometry, &b.geometry)?;
    Ok(GeoGeometry { crs: a.crs.clone(), geometry })
}

fn intersection_geometry(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<Geometry<f64>, GeoError> {
    let geometries = [a, b];
    let (a, b) = (Layers::of([a])?, Layers::of([b])?);
    let mut found = Layers::default();
    let mut add = |part: Layers| {
        found.points.extend(part.points);
        found.lines.extend(part.lines);
        found.surface.0.extend(part.surface.0);
    };
    if !a.surface.0.is_empty() && !b.surface.0.is_empty() {
        add(common_to_surfaces(&a.surface, &b.surface)?);
    }
    for (one, other) in [(&a, &b), (&b, &a)] {
        if !one.lines.is_empty() && !other.surface.0.is_empty() {
            add(clip(&one.lines, &other.surface, Side::Inside)?);
        }
    }
    if !a.lines.is_empty() && !b.lines.is_empty() {
        add(common_to_lines(&a.lines, &b.lines)?);
    }
    for (one, other) in [(&a, geometries[1]), (&b, geometries[0])] {
        let points = one
            .points
            .iter()
            .filter(|c| has(other, c))
            .copied()
            .collect();
        add(Layers {
            points,
            ..Layers::default()
        });
    }
    // Between collections, one pair of parts can meet inside what another pair shares.
    if [&a, &b]
        .iter()
        .any(|g| g.present().iter().filter(|p| **p).count() > 1)
    {
        let [a, b] = geometries;
        let lattice = Lattice::new(|| a.coords_iter().chain(b.coords_iter()));
        found = found.without_repeats(2.0 / lattice.scale)?;
    }
    let is_surface = |g: &Layers| g.dimension() == Some(2);
    let empty = if is_surface(&a) && is_surface(&b) {
        2
    } else {
        0
    };
    Ok(found
        .into_geometry()
        .unwrap_or_else(|| empty_of_dimension(empty)))
}

/// Whether `c` is in `g`. This asks one part after the other: `CoordinatePosition` counts
/// a point on the boundary of two parts as outside.
fn has(g: &Geometry<f64>, c: &Coord<f64>) -> bool {
    g.intersects(c)
}

impl Layers {
    /// Takes away the curves on a surface, and the points within `reach` of the rest.
    fn without_repeats(mut self, reach: f64) -> Result<Self, GeoError> {
        if !self.lines.is_empty() && !self.surface.0.is_empty() {
            self.lines = clip(&self.lines, &self.surface, Side::Outside)?.lines;
        }
        let mut lines = segments(&self.lines);
        lines.extend(ring_lines(&self.surface));
        let mut near = near_lines(&self.points, &lines, reach)?.into_iter();
        let surface = &self.surface;
        self.points
            .retain(|c| near.next() == Some(false) && !surface.intersects(c));
        Ok(self)
    }
}

/// The points common to two sets of curves: isolated crossings, and the segments where
/// they overlap.
fn common_to_lines(a: &[LineString<f64>], b: &[LineString<f64>]) -> Result<Layers, GeoError> {
    let mut lines = segments(a);
    let split = lines.len();
    lines.extend(segments(b));
    let mut hits = Vec::new();
    sweep(&lines, |i, j| {
        if i >= split || j < split {
            return false;
        }
        let hit = line_intersection(lines[i], lines[j]);
        hits.extend(hit.map(|hit| (i, j, hit)));
        hit.is_some()
    })?;
    hits.sort_unstable_by_key(|(i, j, _)| (*i, *j));

    let mut points: Vec<Coord<f64>> = Vec::new();
    let mut overlaps: Vec<Line<f64>> = Vec::new();
    for (_, _, hit) in hits {
        match hit {
            LineIntersection::SinglePoint { intersection, .. } => points.push(intersection),
            LineIntersection::Collinear { intersection } => overlaps.push(intersection),
        }
    }
    // Drop crossing points that already lie on an overlapping segment, up to rounding.
    let ordinates = points.iter().flat_map(|c| [c.x.abs(), c.y.abs()]);
    let reach = ordinates.fold(0.0, f64::max) * 2f64.powi(-40);
    let mut on_overlap = near_lines(&points, &overlaps, reach)?.into_iter();
    points.retain(|_| on_overlap.next() == Some(false));
    Ok(Layers {
        points,
        lines: overlaps
            .iter()
            .map(|l| LineString(vec![l.start, l.end]))
            .collect(),
        ..Layers::default()
    })
}

/// Which part of a curve a [`clip`] keeps. The boundary of the surface is inside.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Inside,
    Outside,
}

/// Clips `lines` to one side of `surface` on an integer [`Lattice`], each line on its own.
/// `Inside` also returns the points where a line only touches the surface.
fn clip(
    lines: &[LineString<f64>],
    surface: &MultiPolygon<f64>,
    side: Side,
) -> Result<Layers, GeoError> {
    check_clip(lines, surface)?;
    let of_lines = || lines.iter().flat_map(|line| line.0.iter().copied());
    let lattice = Lattice::new(|| of_lines().chain(surface.coords_iter()));
    let paths = lines
        .iter()
        .map(|line| line.0.iter().map(|c| lattice.cell(*c)).collect());
    let mut operands = [paths.collect(), lattice.rings(surface)];
    share_near_vertices(&mut operands, [false, true])?;
    let [paths, rings] = operands.map(|operand| {
        operand
            .iter()
            .map(|r| r.iter().map(int_point).collect())
            .collect::<Vec<Vec<_>>>()
    });

    // Even-odd fill is winding-direction-insensitive and resolves holes
    // correctly regardless of how the WKT oriented the rings (verified by
    // spike); the positive/negative rules are NOT — do not use them.
    let rule = ClipRule {
        invert: side == Side::Outside,
        boundary_included: true,
    };
    let size = rings.iter().map(Vec::len).sum::<usize>();
    // One limit for all lines: each of them is compared with the whole polygon.
    let clipped: Vec<Vec<Vec<IntPoint>>> = overlay(|| {
        let clip_path = |path: &Vec<IntPoint>| {
            let mut operation = StringOverlay::new(size + path.len());
            operation.add_shape_contours(&rings);
            operation.add_string_path(path);
            operation.clip_string_lines(FillRule::EvenOdd, rule)
        };
        paths.iter().map(clip_path).collect()
    })?;

    let mut found = Layers::default();
    if side == Side::Inside {
        let corners: HashSet<&IntPoint> = rings.iter().flatten().collect();
        // The pieces keep all vertices of the paths that are inside.
        let kept: HashSet<&IntPoint> = clipped.iter().flatten().flatten().collect();
        for (line, path) in lines.iter().zip(&paths) {
            let touches = path
                .iter()
                .filter(|p| corners.contains(p) && !kept.contains(p));
            found.points.extend(touches.map(|p| lattice.coord(*p)));
            // A line in a single cell has no pieces.
            let is_point = path.windows(2).all(|p| p[0] == p[1]);
            found.points.extend(
                line.0
                    .first()
                    .filter(|c| is_point && surface.intersects(*c)),
            );
        }
    }
    found.lines = clipped
        .iter()
        .flatten()
        .filter_map(|piece| lattice.path(piece))
        .collect();
    Ok(found)
}

/// The parameter t∈[0,1] of `c` along `seg` (projection onto the longer axis;
/// `seg` is assumed non-degenerate here).
fn param_of(seg: Line<f64>, c: Coord<f64>) -> f64 {
    let dx = seg.end.x - seg.start.x;
    let dy = seg.end.y - seg.start.y;
    if dx.abs() >= dy.abs() {
        if dx == 0.0 {
            0.0
        } else {
            (c.x - seg.start.x) / dx
        }
    } else {
        (c.y - seg.start.y) / dy
    }
}

/// The coord at parameter t along `seg`.
fn at_param(seg: Line<f64>, t: f64) -> Coord<f64> {
    Coord {
        x: seg.start.x + (seg.end.x - seg.start.x) * t,
        y: seg.start.y + (seg.end.y - seg.start.y) * t,
    }
}

/// Stitch consecutive clip pieces that share an endpoint back into longer
/// linestrings (so a straight clipped span returns one LINESTRING, not many
/// two-vertex hops). A simple greedy chain; good enough for the clip output.
fn merge_pieces(pieces: &mut Vec<LineString<f64>>) {
    let mut merged: Vec<LineString<f64>> = Vec::new();
    for piece in pieces.drain(..) {
        let mut coords = piece.0;
        if coords.len() < 2 {
            continue;
        }
        match merged.last_mut() {
            Some(prev) if coord_eq(*prev.0.last().unwrap(), coords[0]) => {
                prev.0.extend_from_slice(&coords[1..]);
            }
            _ => merged.push(LineString(std::mem::take(&mut coords))),
        }
    }
    *pieces = merged;
}

/// `a − b` for two 1-D operands (line − line): the portions of `a` not
/// collinearly covered by `b`. Crossing points are measure-zero in a 1-D point
/// set, so only the COLLINEAR overlaps of `b` are removed (a curve minus a set
/// of isolated points is the same curve). Implemented by linear referencing:
/// for each segment of `a`, subtract the parameter intervals where a segment of
/// `b` overlaps it.
fn line_minus_lines(
    a: &[LineString<f64>],
    b: &[LineString<f64>],
) -> Result<Vec<LineString<f64>>, GeoError> {
    let mut lines = segments(a);
    let split = lines.len();
    lines.extend(segments(b));
    // The parameter intervals (segment of `a`, lo, hi), within [0,1], where `b` overlaps.
    let mut covered: Vec<(usize, f64, f64)> = Vec::new();
    sweep(&lines, |i, j| {
        if i >= split || j < split || coord_eq(lines[i].start, lines[i].end) {
            return false;
        }
        let Some(LineIntersection::Collinear { intersection }) =
            line_intersection(lines[i], lines[j])
        else {
            return false;
        };
        let t0 = param_of(lines[i], intersection.start).clamp(0.0, 1.0);
        let t1 = param_of(lines[i], intersection.end).clamp(0.0, 1.0);
        if (t1 - t0).abs() > 1e-12 {
            covered.push((i, t0.min(t1), t0.max(t1)));
        }
        true
    })?;
    covered.sort_unstable_by(|x, y| x.0.cmp(&y.0).then(x.1.total_cmp(&y.1)));
    let mut covered = covered.into_iter().peekable();

    let mut pieces: Vec<LineString<f64>> = Vec::new();
    for (i, seg) in lines[..split].iter().enumerate() {
        if coord_eq(seg.start, seg.end) {
            continue;
        }
        // Emit the GAPS between covered intervals as surviving sub-segments.
        let mut cursor = 0.0_f64;
        while let Some((_, lo, hi)) = covered.next_if(|c| c.0 == i) {
            if lo - cursor > 1e-12 {
                pieces.push(LineString(vec![at_param(*seg, cursor), at_param(*seg, lo)]));
            }
            cursor = cursor.max(hi);
        }
        if 1.0 - cursor > 1e-12 {
            pieces.push(LineString(vec![at_param(*seg, cursor), at_param(*seg, 1.0)]));
        }
    }
    merge_pieces(&mut pieces);
    Ok(pieces)
}

// ---- union ------------------------------------------------------------------------

/// `geof:union` — the geometry of the points in `a` OR `b`.
///
/// - polygon ∪ polygon → POLYGON or MULTIPOLYGON (polygon overlay),
/// - point ∪ point → MULTIPOINT (the union of the coordinate sets),
/// - line ∪ line → MULTILINESTRING (the constituent curves, concatenated; this
///   is a valid OGC union — overlapping curves are NOT dissolved/noded, which
///   `geo` cannot do for 1-D geometry),
/// - mixed-dimension union → GEOMETRYCOLLECTION of the two operands,
/// - a collection ∪ anything → the same by dimension: all points, all curves,
///   and all surfaces united into one.
pub fn union(a: &GeoGeometry, b: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    ensure_compatible(a, b)?;
    let geometry = union_geometry(&a.geometry, &b.geometry)?;
    Ok(GeoGeometry { crs: a.crs.clone(), geometry })
}

fn union_geometry(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<Geometry<f64>, GeoError> {
    if let (Some(pa), Some(pb)) = (polygonal(a), polygonal(b)) {
        return Ok(collect_polygons(polygon_overlay(
            &pa,
            &pb,
            OverlayRule::Union,
        )?));
    }
    // Empty operand: the union is the other operand (cloned).
    if a.is_empty() || b.is_empty() {
        return Ok(if a.is_empty() { b } else { a }.clone());
    }
    let is_collection = |g: &Geometry<f64>| matches!(g, Geometry::GeometryCollection(_));
    if !is_collection(a) && !is_collection(b) && a.dimensions() != b.dimensions() {
        // A heterogeneous union is exactly a GEOMETRYCOLLECTION.
        let parts = vec![a.clone(), b.clone()];
        return Ok(Geometry::GeometryCollection(GeometryCollection(parts)));
    }
    Ok(Layers::of([a, b])?
        .into_geometry()
        .unwrap_or_else(|| empty_of_dimension(0)))
}

// ---- difference / symDifference ---------------------------------------------------

/// `geof:difference` — the geometry of the points in `a` but NOT in `b`.
///
/// - polygon − polygon → POLYGON or MULTIPOLYGON (polygon overlay),
/// - point − anything → the points of `a` that do NOT lie on `b` (MULTIPOINT),
/// - point − point (special-cased by the above): exact set subtraction,
/// - line − polygon → the portions of the line OUTSIDE the polygon, as a
///   (MULTI)LINESTRING (`i_overlay` string-line clip),
/// - line − line → the portions of `a` not collinearly overlapped by `b`
///   (linear-referencing subtraction; crossing points are measure-zero),
/// - polygon − line / polygon − point → the polygon unchanged (subtracting a
///   lower-dimensional, measure-zero set from a surface leaves it intact),
/// - collections → the same for each dimension.
pub fn difference(a: &GeoGeometry, b: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    ensure_compatible(a, b)?;
    let geometry = difference_geometry(&a.geometry, &b.geometry)?;
    Ok(GeoGeometry { crs: a.crs.clone(), geometry })
}

fn difference_geometry(a: &Geometry<f64>, b: &Geometry<f64>) -> Result<Geometry<f64>, GeoError> {
    let (mut left, right) = (Layers::of([a])?, Layers::of([b])?);
    let Some(dimension) = left.dimension() else {
        return Ok(empty_of_dimension(0));
    };
    // Only a part of the same or a higher dimension takes something away.
    let lowest = left.present().iter().position(|p| *p).unwrap_or(0);
    if right.dimension().is_none_or(|d| usize::from(d) < lowest) {
        return Ok(a.clone());
    }
    left.points.retain(|c| !has(b, c));
    if !left.lines.is_empty() && !right.lines.is_empty() {
        left.lines = line_minus_lines(&left.lines, &right.lines)?;
    }
    if !right.surface.0.is_empty() {
        // The polygon is a CLOSED set, so a span lying ALONG its boundary belongs to the
        // polygon and is removed: line−polygon is the complement of line∩polygon.
        if !left.lines.is_empty() {
            left.lines = clip(&left.lines, &right.surface, Side::Outside)?.lines;
        }
        if !left.surface.0.is_empty() {
            left.surface = polygon_overlay(&left.surface, &right.surface, OverlayRule::Difference)?;
        }
    }
    Ok(left
        .into_geometry()
        .unwrap_or_else(|| empty_of_dimension(dimension)))
}

/// `geof:symDifference` — the geometry of the points in exactly one of `a`, `b`
/// (i.e. (a−b) ∪ (b−a)).
///
/// - polygon ∆ polygon → POLYGON or MULTIPOLYGON (polygon overlay),
/// - point ∆ point → MULTIPOINT (the symmetric difference of the coord sets),
/// - point ∆ line/polygon (either order) → the points of the 0-D operand not on
///   the other, unioned with the other operand (a GEOMETRYCOLLECTION when mixed
///   dimension),
/// - line ∆ line → (a−b) ∪ (b−a): the non-shared portions of both curves, as a
///   (MULTI)LINESTRING (linear-referencing subtraction),
/// - line ∆ polygon (either order) → (line outside polygon) ∪ polygon, a
///   GEOMETRYCOLLECTION (polygon − line is the polygon unchanged).
pub fn sym_difference(a: &GeoGeometry, b: &GeoGeometry) -> Result<GeoGeometry, GeoError> {
    ensure_compatible(a, b)?;
    let geometry = sym_difference_geometry(&a.geometry, &b.geometry)?;
    Ok(GeoGeometry { crs: a.crs.clone(), geometry })
}

fn sym_difference_geometry(
    a: &Geometry<f64>,
    b: &Geometry<f64>,
) -> Result<Geometry<f64>, GeoError> {
    if let (Some(pa), Some(pb)) = (polygonal(a), polygonal(b)) {
        return Ok(collect_polygons(polygon_overlay(
            &pa,
            &pb,
            OverlayRule::Xor,
        )?));
    }
    // `union_geometry` collapses same-dimension results and emits a
    // GEOMETRYCOLLECTION for mixed dimensions.
    union_geometry(&difference_geometry(a, b)?, &difference_geometry(b, a)?)
}

// ---- geof:buffer -------------------------------------------------------------------

/// `geof:buffer(geom, radius, units)` — all points within `radius` of the
/// geometry, as a MULTIPOLYGON (geo 0.33's `Buffer`, rounded joins/caps).
///
/// - Metric units require a geographic CRS: the geometry is projected into a
///   LOCAL EQUIRECTANGULAR metre frame about its bounding-box centre, buffered
///   there, and unprojected — accurate at local scale and increasingly
///   distorted for continent-scale geometries or near the poles.
/// - [`Unit::Degree`] / [`Unit::Radian`] buffer in euclidean coordinate space
///   (degrees for geographic CRSs, raw units for [`Crs::Other`]).
///
/// A radius that is not finite is [`GeoError::Unsupported`], and so is one below 2^-25 of
/// the extent, or 2^-40 of the largest coordinate, if `g` contains a line.
pub fn buffer(g: &GeoGeometry, radius: f64, unit: Unit) -> Result<GeoGeometry, GeoError> {
    let buffered = match unit.meters_scale() {
        Some(scale) => {
            let frame = LocalMetricFrame::for_geometry(g, "buffer")?;
            planar_buffer(&frame.project(&g.geometry), radius * scale)?.map_coords(|c| Coord {
                x: c.x / frame.x_scale,
                y: c.y / METERS_PER_DEGREE,
            })
        }
        None => {
            let d = match unit {
                Unit::Radian => radius.to_degrees(),
                _ => radius,
            };
            planar_buffer(&g.geometry, d)?
        }
    };
    GeoGeometry { crs: g.crs.clone(), geometry: Geometry::MultiPolygon(buffered) }.checked()
}

fn has_line(g: &Geometry<f64>) -> bool {
    match g {
        Geometry::Line(_) | Geometry::LineString(_) | Geometry::MultiLineString(_) => true,
        Geometry::GeometryCollection(parts) => parts.iter().any(has_line),
        _ => false,
    }
}

/// The smallest radius [`planar_buffer`] accepts for `g`; zero without lines. `i_overlay`
/// rounds to a grid of 2^30 steps per extent, and its contour walk may not end when the
/// radius is only a few grid steps or a few ulps.
fn min_line_radius(g: &Geometry<f64>) -> f64 {
    const OF_EXTENT: f64 = 1.0 / (1u64 << 25) as f64;
    const OF_COORDINATE: f64 = 1.0 / (1u64 << 40) as f64;
    let Some(rect) = g.bounding_rect().filter(|_| has_line(g)) else { return 0.0 };
    let (min, max) = (rect.min(), rect.max());
    let extent = rect.width().max(rect.height());
    let coordinate = [min.x, min.y, max.x, max.y].into_iter().map(f64::abs).fold(0.0, f64::max);
    (extent * OF_EXTENT).max(coordinate * OF_COORDINATE)
}

fn planar_buffer(g: &Geometry<f64>, radius: f64) -> Result<MultiPolygon<f64>, GeoError> {
    let radius = in_range(radius).ok_or_else(|| {
        GeoError::Unsupported("geof:buffer radius is not finite or is out of range".to_string())
    })?;
    if radius != 0.0 && radius.abs() < min_line_radius(g) {
        return Err(GeoError::Unsupported(
            "geof:buffer radius is too small for the extent of the geometry".to_string(),
        ));
    }
    let g = without_short_paths(g, ShortPaths::ForBuffer);
    check_buffer(&g, radius)?;
    overlay(|| g.buffer(radius))
}

// ---- Lexical-level mirrors (the engine-builtin shape) ------------------------------

/// Lexical-level `geof:` helpers: arguments and geometry results are
/// `geo:wktLiteral` lexical forms (plus plain `f64` / `bool`).
pub mod lex {
    use super::Unit;
    use crate::literal::parse_wkt_literal;
    use crate::GeoError;

    /// `geof:distance(?a, ?b, ?unitIri)`.
    pub fn distance(a: &str, b: &str, unit_iri: &str) -> Result<f64, GeoError> {
        super::distance(&parse_wkt_literal(a)?, &parse_wkt_literal(b)?, Unit::from_iri(unit_iri)?)
    }

    /// `geof:metricArea(?a)` -> square metres.
    pub fn metric_area(a: &str) -> Result<f64, GeoError> {
        super::metric_area(&parse_wkt_literal(a)?)
    }

    /// `geof:metricLength(?a)` -> metres.
    pub fn metric_length(a: &str) -> Result<f64, GeoError> {
        super::metric_length(&parse_wkt_literal(a)?)
    }

    /// `geof:metricPerimeter(?a)` -> metres.
    pub fn metric_perimeter(a: &str) -> Result<f64, GeoError> {
        super::metric_perimeter(&parse_wkt_literal(a)?)
    }

    macro_rules! lex_relation {
        ($(#[$doc:meta])* $name:ident) => {
            $(#[$doc])*
            pub fn $name(a: &str, b: &str) -> Result<bool, GeoError> {
                super::$name(&parse_wkt_literal(a)?, &parse_wkt_literal(b)?)
            }
        };
    }

    lex_relation!(
        /// `geof:sfEquals(?a, ?b)`.
        sf_equals
    );
    lex_relation!(
        /// `geof:sfDisjoint(?a, ?b)`.
        sf_disjoint
    );
    lex_relation!(
        /// `geof:sfIntersects(?a, ?b)`.
        sf_intersects
    );
    lex_relation!(
        /// `geof:sfTouches(?a, ?b)`.
        sf_touches
    );
    lex_relation!(
        /// `geof:sfCrosses(?a, ?b)`.
        sf_crosses
    );
    lex_relation!(
        /// `geof:sfWithin(?a, ?b)`.
        sf_within
    );
    lex_relation!(
        /// `geof:sfContains(?a, ?b)`.
        sf_contains
    );
    lex_relation!(
        /// `geof:sfOverlaps(?a, ?b)`.
        sf_overlaps
    );

    macro_rules! lex_geometry_fn {
        ($(#[$doc:meta])* $name:ident) => {
            $(#[$doc])*
            pub fn $name(a: &str) -> Result<String, GeoError> {
                Ok(super::$name(&parse_wkt_literal(a)?)?.to_wkt_literal())
            }
        };
    }

    lex_geometry_fn!(
        /// `geof:envelope(?a)` -> wktLiteral lexical form.
        envelope
    );
    lex_geometry_fn!(
        /// `geof:convexHull(?a)` -> wktLiteral lexical form.
        convex_hull
    );
    lex_geometry_fn!(
        /// `geof:boundary(?a)` -> wktLiteral lexical form.
        boundary
    );
    lex_geometry_fn!(
        /// `geof:centroid(?a)` -> wktLiteral point lexical form.
        centroid
    );

    /// `geof:simplify(?a, ?tolerance)` -> wktLiteral lexical form.
    pub fn simplify(a: &str, tolerance: f64) -> Result<String, GeoError> {
        Ok(super::simplify(&parse_wkt_literal(a)?, tolerance)?.to_wkt_literal())
    }

    /// `geof:getSRID(?a)` -> the geometry's CRS IRI (an `xsd:anyURI` value).
    pub fn get_srid(a: &str) -> Result<String, GeoError> {
        Ok(parse_wkt_literal(a)?.crs.iri().to_string())
    }

    /// `geof:relate(?a, ?b, ?de9imPattern)`.
    pub fn relate(a: &str, b: &str, pattern: &str) -> Result<bool, GeoError> {
        super::relate(&parse_wkt_literal(a)?, &parse_wkt_literal(b)?, pattern)
    }

    lex_relation!(
        /// `geof:ehEquals(?a, ?b)`.
        eh_equals
    );
    lex_relation!(
        /// `geof:ehDisjoint(?a, ?b)`.
        eh_disjoint
    );
    lex_relation!(
        /// `geof:ehMeet(?a, ?b)`.
        eh_meet
    );
    lex_relation!(
        /// `geof:ehOverlap(?a, ?b)`.
        eh_overlap
    );
    lex_relation!(
        /// `geof:ehCovers(?a, ?b)`.
        eh_covers
    );
    lex_relation!(
        /// `geof:ehCoveredBy(?a, ?b)`.
        eh_covered_by
    );
    lex_relation!(
        /// `geof:ehInside(?a, ?b)`.
        eh_inside
    );
    lex_relation!(
        /// `geof:ehContains(?a, ?b)`.
        eh_contains
    );
    lex_relation!(
        /// `geof:rcc8eq(?a, ?b)`.
        rcc8_eq
    );
    lex_relation!(
        /// `geof:rcc8dc(?a, ?b)`.
        rcc8_dc
    );
    lex_relation!(
        /// `geof:rcc8ec(?a, ?b)`.
        rcc8_ec
    );
    lex_relation!(
        /// `geof:rcc8po(?a, ?b)`.
        rcc8_po
    );
    lex_relation!(
        /// `geof:rcc8tppi(?a, ?b)`.
        rcc8_tppi
    );
    lex_relation!(
        /// `geof:rcc8tpp(?a, ?b)`.
        rcc8_tpp
    );
    lex_relation!(
        /// `geof:rcc8ntpp(?a, ?b)`.
        rcc8_ntpp
    );
    lex_relation!(
        /// `geof:rcc8ntppi(?a, ?b)`.
        rcc8_ntppi
    );

    macro_rules! lex_set_operation {
        ($(#[$doc:meta])* $name:ident) => {
            $(#[$doc])*
            pub fn $name(a: &str, b: &str) -> Result<String, GeoError> {
                Ok(super::$name(&parse_wkt_literal(a)?, &parse_wkt_literal(b)?)?.to_wkt_literal())
            }
        };
    }

    lex_set_operation!(
        /// `geof:intersection(?a, ?b)` -> wktLiteral lexical form (see
        /// [`super::intersection`]).
        intersection
    );
    lex_set_operation!(
        /// `geof:union(?a, ?b)` -> wktLiteral lexical form (see [`super::union`]).
        union
    );
    lex_set_operation!(
        /// `geof:difference(?a, ?b)` -> wktLiteral lexical form (see
        /// [`super::difference`]).
        difference
    );
    lex_set_operation!(
        /// `geof:symDifference(?a, ?b)` -> wktLiteral lexical form (see
        /// [`super::sym_difference`]).
        sym_difference
    );

    /// `geof:buffer(?a, ?radius, ?unitIri)` -> wktLiteral lexical form.
    pub fn buffer(a: &str, radius: f64, unit_iri: &str) -> Result<String, GeoError> {
        Ok(super::buffer(&parse_wkt_literal(a)?, radius, Unit::from_iri(unit_iri)?)?
            .to_wkt_literal())
    }
}

#[cfg(test)]
mod tests {
    use super::{is_empty, max_x, max_y, min_x, min_y};
    use crate::{parse_wkt_literal, GeoError, GeoGeometry};

    type CoordinateAccessor = fn(&GeoGeometry) -> Result<f64, GeoError>;

    fn assert_close(actual: Result<f64, GeoError>, expected: f64) {
        let actual = actual.expect("bounding coordinate");
        assert!(
            (actual - expected).abs() < 1e-12,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn bounding_coordinates_distinguish_polygon_extrema() {
        let polygon = parse_wkt_literal("POLYGON((0 0, 4 0, 4 3, 0 3, 0 0))")
            .expect("polygon WKT");

        assert_close(max_x(&polygon), 4.0);
        assert_close(min_x(&polygon), 0.0);
        assert_close(max_y(&polygon), 3.0);
        assert_close(min_y(&polygon), 0.0);
    }

    #[test]
    fn point_has_identical_minimum_and_maximum_coordinates() {
        let point = parse_wkt_literal("POINT(2.5 -1.5)").expect("point WKT");

        assert_close(max_x(&point), 2.5);
        assert_close(min_x(&point), 2.5);
        assert_close(max_y(&point), -1.5);
        assert_close(min_y(&point), -1.5);
    }

    #[test]
    fn empty_geometry_has_no_bounding_coordinates() {
        let empty = parse_wkt_literal("GEOMETRYCOLLECTION EMPTY").expect("empty WKT");
        let accessors: [CoordinateAccessor; 4] = [max_x, min_x, max_y, min_y];

        for accessor in accessors {
            assert!(matches!(
                accessor(&empty),
                Err(GeoError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn empty_predicate_distinguishes_empty_and_non_empty_geometries() {
        for (wkt, expected) in [
            ("POINT(1 2)", false),
            ("POINT EMPTY", true),
            ("LINESTRING EMPTY", true),
            ("POLYGON((0 0,1 0,1 1,0 1,0 0))", false),
        ] {
            let geometry = parse_wkt_literal(wkt).expect("geometry WKT");
            assert_eq!(is_empty(&geometry), Ok(expected), "WKT: {wkt}");
        }
    }
}
