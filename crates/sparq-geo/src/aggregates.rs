//! The GeoSPARQL 1.1 spatial aggregates `geof:aggBoundingBox`, `geof:aggConvexHull` and
//! `geof:aggUnion`, which turn the geometries of a group into one geometry.
//!
//! [`geof_aggregate_registry`] packages them for a SPARQL `GROUP BY`:
//!
//! ```
//! use sparq_core::Graph;
//! use sparq_geo::geof_aggregate_registry;
//!
//! let g = Graph::load_str(r#"
//!     @prefix geo: <http://www.opengis.net/ont/geosparql#> .
//!     <http://ex/a> <http://ex/shape> "POLYGON((0 0, 2 0, 2 2, 0 2, 0 0))"^^geo:wktLiteral .
//!     <http://ex/b> <http://ex/shape> "POINT(5 1)"^^geo:wktLiteral .
//! "#, "turtle").unwrap();
//! let r = sparq_engine::query_with_aggregates(&g,
//!     "PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
//!      SELECT (geof:aggBoundingBox(?w) AS ?box) WHERE { ?s <http://ex/shape> ?w }",
//!     &geof_aggregate_registry()).unwrap();
//! let around = r.rows[0][0].as_ref().unwrap().to_string();
//! assert!(around.starts_with("\"POLYGON((5 0,5 2,0 2,0 0,5 0))\""), "{around}");
//! ```
//!
//! A query that also calls scalar `geof:` functions needs both registries: run it inside
//! [`sparq_engine::with_functions`].
//!
//! * The members of a group are `geo:wktLiteral` or `geo:gmlLiteral` literals in compatible
//!   CRSs. The result is a `geo:wktLiteral` in the CRS of the first member.
//! * If a member has no value, is not a geometry or can't be parsed, the aggregate has no
//!   value, as for `SUM` in SPARQL. `FILTER(BOUND(?g))` leaves out solutions without one.
//! * An empty group has no value either.
//!
//! `geof:aggBoundingCircle`, `geof:aggCentroid` and `geof:aggConcaveHull` are not implemented.

use crate::crossings::{check_overlay, ring_lines};
use crate::geof::{
    collect_lines, collect_points, collect_polygons, convex_hull, ensure_compatible, envelope,
    line_strings, point_coords, polygon_overlay, polygonal,
};
use crate::literal::{parse_geometry_literal, GeoGeometry};
use crate::vocab::{GEOF_NS, WKT_LITERAL};
use crate::GeoError;
use geo::{BoundingRect, CoordsIter, HasDimensions, Intersects};
use geo_types::{Geometry, GeometryCollection, MultiPoint, MultiPolygon, Point, Rect};
use i_overlay::core::overlay_rule::OverlayRule;
use oxrdf::{Literal, NamedNode, Term};
use sparq_engine::CustomAggregateRegistry;

/// `geof:aggBoundingBox` — the smallest axis-parallel rectangle around all `members`, as a
/// polygon. Empty geometries don't count. `None` if there are no members, and
/// [`GeoError::Unsupported`] if all of them are empty.
pub fn agg_bounding_box(members: &[GeoGeometry]) -> Result<Option<GeoGeometry>, GeoError> {
    // The corners of the box of each member are enough.
    around(members, envelope, |g| {
        let corners = g.bounding_rect().map(|r| [r.min(), r.max()]);
        corners.into_iter().flatten().map(Point).collect()
    })
}

/// `geof:aggConvexHull` — the convex hull of all `members` together. Empty geometries don't
/// count. `None` if there are no members, and [`GeoError::Unsupported`] if all of them are
/// empty.
pub fn agg_convex_hull(members: &[GeoGeometry]) -> Result<Option<GeoGeometry>, GeoError> {
    around(members, convex_hull, |g| {
        g.coords_iter().map(Point).collect()
    })
}

/// `shape` of the points that `points` picks from each member.
fn around(
    members: &[GeoGeometry],
    shape: fn(&GeoGeometry) -> Result<GeoGeometry, GeoError>,
    points: fn(&Geometry<f64>) -> Vec<Point<f64>>,
) -> Result<Option<GeoGeometry>, GeoError> {
    let Some(first) = compatible(members)? else {
        return Ok(None);
    };
    let points = members.iter().flat_map(|m| points(&m.geometry)).collect();
    let all = Geometry::MultiPoint(MultiPoint(points));
    shape(&GeoGeometry {
        crs: first.crs.clone(),
        geometry: all,
    })
    .map(Some)
}

/// `geof:aggUnion` — the union of all `members`. `None` if there are none.
///
/// It equals [`crate::geof::union`] of one member after the other. Surfaces are dissolved
/// into a `POLYGON` or `MULTIPOLYGON`. Points become one `MULTIPOINT` without repeats, and
/// curves one `MULTILINESTRING`, in which overlapping curves stay. A mixed group gives a
/// `GEOMETRYCOLLECTION` with one part for each of these. The parts of a member that is a
/// collection count one by one.
///
/// The surfaces of the group together have to stay within the limits for one overlay.
pub fn agg_union(members: &[GeoGeometry]) -> Result<Option<GeoGeometry>, GeoError> {
    let Some(first) = compatible(members)? else {
        return Ok(None);
    };
    if members.len() == 1 {
        return Ok(Some(first.clone()));
    }
    let mut parts = Vec::new();
    members
        .iter()
        .for_each(|m| flatten(&m.geometry, &mut parts));

    let points: Vec<_> = parts.iter().flat_map(|g| point_coords(g)).collect();
    let lines: Vec<_> = parts.iter().flat_map(|g| line_strings(g)).collect();
    let surfaces: Vec<_> = parts
        .iter()
        .filter_map(|g| polygonal(g))
        .filter_map(|surface| Some((surface.bounding_rect()?, surface)))
        .collect();
    if surfaces.len() > 1 {
        check_overlay(
            surfaces
                .iter()
                .flat_map(|(_, surface)| ring_lines(surface))
                .collect(),
        )?;
    }

    let mut kinds = Vec::new();
    if !points.is_empty() {
        kinds.push(collect_points(points));
    }
    if !lines.is_empty() {
        kinds.push(collect_lines(lines));
    }
    if let Some((_, surface)) = dissolve(surfaces)? {
        kinds.push(collect_polygons(surface));
    }
    let geometry = match kinds.len() {
        0 => first.geometry.clone(),
        1 => kinds.remove(0),
        _ => Geometry::GeometryCollection(GeometryCollection(kinds)),
    };
    Ok(Some(GeoGeometry {
        crs: first.crs.clone(),
        geometry,
    }))
}

/// The first member, after a check that the others are in compatible CRSs.
fn compatible(members: &[GeoGeometry]) -> Result<Option<&GeoGeometry>, GeoError> {
    let Some(first) = members.first() else {
        return Ok(None);
    };
    members
        .iter()
        .try_for_each(|m| ensure_compatible(first, m))?;
    Ok(Some(first))
}

/// The parts of `g` that are neither collections nor empty.
fn flatten<'a>(g: &'a Geometry<f64>, out: &mut Vec<&'a Geometry<f64>>) {
    match g {
        Geometry::GeometryCollection(parts) => parts.iter().for_each(|part| flatten(part, out)),
        part if part.is_empty() => {}
        part => out.push(part),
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
                let both = polygon_overlay(&a, &b, OverlayRule::Union)?;
                a = polygonal(&both).unwrap_or(a);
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

type Aggregate = fn(&[GeoGeometry]) -> Result<Option<GeoGeometry>, GeoError>;

/// The spatial aggregates as a sparq-engine [`CustomAggregateRegistry`], for
/// [`sparq_engine::query_with_aggregates`]. See the [module documentation](self).
pub fn geof_aggregate_registry() -> CustomAggregateRegistry {
    let mut reg = CustomAggregateRegistry::new();
    let all: [(&'static str, Aggregate); 3] = [
        ("aggBoundingBox", agg_bounding_box),
        ("aggConvexHull", agg_convex_hull),
        ("aggUnion", agg_union),
    ];
    for (name, f) in all {
        reg.register(
            format!("{GEOF_NS}{name}"),
            move |members: &[Option<Term>]| {
                let members = members.iter().map(|m| match m {
                    Some(Term::Literal(l)) => {
                        parse_geometry_literal(l.value(), l.datatype().as_str())
                            .map_err(|e| format!("geof:{name}: {e}"))
                    }
                    Some(other) => Err(format!("geof:{name}: {other} is not a geometry literal")),
                    None => Err(format!("geof:{name}: a member of the group has no value")),
                });
                let result = f(&members.collect::<Result<Vec<_>, _>>()?);
                let result = result.map_err(|e| format!("geof:{name}: {e}"))?;
                Ok(result.map(|g| {
                    let wkt = NamedNode::new_unchecked(WKT_LITERAL);
                    Term::Literal(Literal::new_typed_literal(g.to_wkt_literal(), wkt))
                }))
            },
        );
    }
    reg
}
