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

use crate::geof::{convex_hull, ensure_compatible, envelope, Layers};
use crate::literal::{parse_geometry_literal, GeoGeometry};
use crate::vocab::{GEOF_NS, WKT_LITERAL};
use crate::GeoError;
use geo::{BoundingRect, CoordsIter};
use geo_types::{Geometry, MultiPoint, Point};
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
    let union = Layers::of(members.iter().map(|m| &m.geometry))?;
    let geometry = union
        .into_geometry()
        .unwrap_or_else(|| first.geometry.clone());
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
