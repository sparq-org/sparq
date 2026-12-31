---
name: geosparql
description: "Use when adding GeoSPARQL spatial support to the sparq RDF/SPARQL engine — parsing geo:wktLiteral and geo:gmlLiteral (GML Simple-Features) geometries, calling geof: functions (distance, metricArea/metricLength/metricPerimeter/centroid, bounding coordinates, isEmpty, simplify, sf*/eh*/rcc8* DE-9IM relations, geometry/set operations, getSRID) inside SPARQL FILTER/BIND/SELECT via the sparq-engine extension-function registry, or building an R-tree GeoIndex over a Graph for within_distance / nearest / intersects queries. Crate: sparq-geo."
---

# sparq-geosparql

`sparq-geo` is the opt-in GeoSPARQL 1.0/1.1 core. It parses `geo:wktLiteral` and
`geo:gmlLiteral`, registers `geof:` spatial functions for `FILTER`, `BIND` and
`SELECT`, and builds an R-tree `GeoIndex` over a `sparq_core::Graph`. The core engine
and lean wasm bundle stay geometry-free.

## Browser

Build [`sparq-geo-wasm`](../../crates/sparq-geo-wasm/README.md) with `npm run build:geo-wasm`
in `js/`. After initializing the module, use `new GeoDataset(data, "trig")` to keep
named graphs available through `GRAPH`. Parse `dataset.query(sparql, false)` with
`JSON.parse` for SELECT or ASK. Pass `true` to compute topology properties such as
`?a geo:sfWithin ?b`. The workbench exposes this as **Compute topology properties**.

`dataset.shape(value, datatype)` reads WKT or GML and returns a GeoJSON geometry
in longitude and latitude. It uses the curated `reproject` transforms. Empty or
invalid shapes, ambiguous or unsupported coordinate systems, and literals over
1 MiB or 10,000 points throw errors. Call `dataset.free()` when finished.

In Rust, `sparq_geo::gml::parse_gml_for_drawing(lex)` adds checks for conflicting
positions, mixed CRSs and open linear rings. It reads GML 2 comma groups as
tuples and drops extra ordinates. Ordinary queries keep the legacy pair grouping.
Use `reproject::to_crs84_for_drawing` before plotting to check geographic and
Web Mercator bounds and reject other projections that fail a round trip.

Query entry points and structural rewrites retain VERSION announcements;
see the [version-pinned EBV rules](../sparql-query/ebv-dialects.md). Unsupported
or incompatible labels do not silently select REC 2013.

## Quickstart

`Cargo.toml`:
```toml
[dependencies]
sparq-geo    = { path = "../sparq-geo" }   # default features include `engine`
sparq-core   = { path = "../sparq-core" }
sparq-engine = { path = "../sparq-engine" }
geo-types    = "0.7"                        # for Point<f64>
oxrdf        = "0.3"                        # for explicit geometry predicates
```

Run `geof:` functions inside a SPARQL query:
```rust
use sparq_core::Graph;
use sparq_engine::query_with_functions;
use sparq_geo::geof_registry;

let g = Graph::load_str(r#"
    @prefix geo: <http://www.opengis.net/ont/geosparql#> .
    <http://ex/london> <http://ex/loc> "POINT(-0.1278 51.5074)"^^geo:wktLiteral .
    <http://ex/paris>  <http://ex/loc> "POINT(2.3522 48.8566)"^^geo:wktLiteral .
"#, "turtle").unwrap();

let reg = geof_registry();               // 45 functions; clone-cheap, Send + Sync
let r = query_with_functions(&g,
    "PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
     PREFIX uom:  <http://www.opengis.net/def/uom/OGC/1.0/>
     SELECT ?a ?b WHERE {
       ?a <http://ex/loc> ?ga . ?b <http://ex/loc> ?gb .
       FILTER(STR(?a) < STR(?b) && geof:distance(?ga, ?gb, uom:kilometre) < 400)
     }", &reg).unwrap();
assert_eq!(r.len(), 1);                   // London–Paris ≈ 343.6 km
```

`POINT` / WKT coordinates are **longitude latitude** (CRS84, the GeoSPARQL default). A leading `<CRS-IRI>` before the WKT selects a CRS; `EPSG:4326` literals are LAT/LONG and are axis-swapped to internal long/lat on parse and back on output.

An empty or whitespace-only `geo:wktLiteral` or `geo:gmlLiteral` represents an
empty geometry in CRS84. GML `Point` and `LineString` elements containing only a
blank `posList` without `count` also represent empty geometries. The list may
contain XML whitespace, including in CDATA, character references, or literal
whitespace entities. A blank list supports a bare doctype or an internal
subset of literal entity declarations. GML `MultiPoint` and `MultiCurve` omit
empty members when parsed. `geof:sfEquals`
returns `true` for two empty geometries in compatible CRSs, including mixed WKT
and GML operands. Dimensions are undefined for empty geometries.
GML coordinate parsing inherits `srsDimension` from the nearest enclosing
element that declares it, with an element's own declaration taking precedence.

## Key APIs

```rust
// --- Geometry literals (always available) ---
pub fn parse_wkt_literal(lex: &str) -> Result<GeoGeometry, GeoError>;   // geo:wktLiteral
pub fn parse_gml_literal(lex: &str) -> Result<GeoGeometry, GeoError>;   // geo:gmlLiteral (GML-SF)
pub fn parse_geometry_literal(value: &str, datatype: &str) -> Result<GeoGeometry, GeoError>; // dispatch by datatype
pub fn is_geometry_datatype(datatype: &str) -> bool;   // geo:wktLiteral | geo:gmlLiteral
pub struct GeoGeometry { pub crs: Crs, pub geometry: geo_types::Geometry<f64> }
impl GeoGeometry { pub fn new(g: Geometry<f64>) -> Self;        // CRS84
                   pub fn to_wkt_literal(&self) -> String;      // lexical form
                   pub fn to_gml_literal(&self) -> String;      // GML 3 lexical form
                   pub fn metadata(&self) -> GeometryMetadata; }// OGC R9 geo: metadata props
pub enum Crs { Crs84, Epsg4326, Other(String) }                 // .iri(), .is_geographic()

// --- geo:Geometry metadata properties (OGC R9; always available) ---
// geo:dimension / coordinateDimension / spatialDimension / isEmpty / isSimple / hasSerialization.
pub struct GeometryMetadata { pub dimension: Option<u8>,          // topological 0/1/2 (None = empty)
    pub coordinate_dimension: Option<u8>, pub spatial_dimension: Option<u8>,  // 2 in this 2-D profile
    pub is_empty: bool, pub is_simple: bool, pub has_serialization: String }  // WKT lexical form
// sparq_geo::metadata::lex::{dimension,coordinate_dimension,spatial_dimension,is_empty,is_simple,
//   has_serialization,metadata}(value, datatype) — the lexical mirror (str + datatype IRI in).

// --- geof: as the SPARQL extension-function registry (default-on `engine` feature) ---
pub fn geof_registry() -> sparq_engine::FunctionRegistry;
// drive with:  sparq_engine::query_with_functions(&graph, sparql, &reg) -> Result<QueryResult, String>
//   or scope another entry point: sparq_engine::with_functions(&reg, || sparq_engine::ask(&g, q))

// --- GeoSPARQL query-rewrite extension: topology PROPERTY forms ---
// OPT-IN `geosparql_rewrite` feature (OFF by default; implies `engine`). The whole
// rewrite combines asserted and geometry-derived matches for topology predicates
// (sf*/eh*/rcc8*). Run the returned PreparedQuery under geof_registry().
// Standard sparq_engine entry points match topology predicates as ordinary RDF triples.
// Conformance: tests/ogc_query_rewrite_ratchet.rs pins the measured property-form
// pass count (the OGC `/conf/query-rewrite-extension` class) in the central scoreboard.
pub fn geosparql_rewrite(sparql: &str) -> Result<sparq_engine::PreparedQuery, String>;
pub fn rewrite_query(q: spargebra::Query) -> spargebra::Query;   // algebra-level form
pub fn is_topology_property(iri: &str) -> bool;                  // recognises the geo: topology IRIs

// --- geof: as plain Rust over GeoGeometry (always available) ---
pub fn distance(a: &GeoGeometry, b: &GeoGeometry, unit: Unit) -> Result<f64, GeoError>;
pub fn metric_area(g: &GeoGeometry) -> Result<f64, GeoError>;       // square metres
pub fn metric_length(g: &GeoGeometry) -> Result<f64, GeoError>;     // metres
pub fn metric_perimeter(g: &GeoGeometry) -> Result<f64, GeoError>;  // metres
pub fn centroid(g: &GeoGeometry) -> Result<GeoGeometry, GeoError>;  // POINT, same CRS
pub fn max_x|min_x|max_y|min_y(g: &GeoGeometry) -> Result<f64, GeoError>; // envelope coordinate, stored CRS
pub fn is_empty(g: &GeoGeometry) -> Result<bool, GeoError>;         // unit-free geometry predicate
pub fn simplify(g: &GeoGeometry, tolerance: f64) -> Result<GeoGeometry, GeoError>; // RDP, same CRS
pub fn sf_within(a, b) -> Result<bool, GeoError>;   // + sf_equals/disjoint/intersects/touches/
                                                    //   crosses/contains/overlaps, eh_*, rcc8_*
pub fn relate(a, b, pattern: &str) -> Result<bool, GeoError>;   // generic 9-char DE-9IM
pub fn envelope|boundary|convex_hull(g: &GeoGeometry) -> Result<GeoGeometry, GeoError>;
pub fn buffer(g: &GeoGeometry, radius: f64, unit: Unit) -> Result<GeoGeometry, GeoError>;
pub fn intersection|union|difference|sym_difference(a, b) -> Result<GeoGeometry, GeoError>;
pub enum Unit { Metre, Kilometre, Mile, Degree, Radian }        // Unit::from_iri(uom_iri)
// geof::lex::* provides wktLiteral-string helpers for geometry operations and relations.

// --- GeoIndex: R-tree over a Graph (always available) ---
pub fn GeoIndex::build(graph: &sparq_core::Graph) -> GeoIndex;
pub fn GeoIndex::build_with_predicates(graph: &sparq_core::Graph, predicates: &[oxrdf::NamedNode]) -> GeoIndex;
pub fn within_distance(&self, center: Point<f64>, meters: f64, limit: Option<usize>) -> Vec<(&Term, f64)>; // + within_distance_wkt(&str, meters, limit)
pub fn nearest(&self, center: Point<f64>, k: usize) -> Vec<(&Term, f64)>;
pub fn intersects(&self, g: &GeoGeometry) -> Vec<&Term>;        // + intersects_wkt(&str)
// `topology_index` feature (OFF by default): exact DE-9IM matches after an R-tree window scan.
pub fn within_region_literals(&self, region: &GeoGeometry) -> Vec<Term>;   // sfWithin(literal, region)
pub fn contains_region_literals(&self, region: &GeoGeometry) -> Vec<Term>; // sfContains(region, literal)
pub fn apply_delta(&mut self, graph: &Graph, inserts: &[[Term;3]], deletes: &[[Term;3]]);
pub fn entries(&self) -> impl Iterator<Item=&Entry>;  // len() / is_empty() / skipped()
```

Function IRIs are all under `http://www.opengis.net/def/function/geosparql/`. Result types in SPARQL: `geof:distance` / `metricArea` / `metricLength` / `metricPerimeter` / `maxX` / `minX` / `maxY` / `minY` → `xsd:double`; `isEmpty` and the relation families → `xsd:boolean`; `envelope`/`boundary`/`centroid`/`convexHull`/`simplify`/`buffer`/the four set ops → `geo:wktLiteral`; `getSRID` → `xsd:anyURI`. sq-lc2io

The OPT-IN `geof_accessors` feature (OFF by default; the default `geof_registry()` byte-set is unchanged) adds the GeoSPARQL 1.1 §8.5 non-topological accessor functions — `geof:dimension` / `geof:coordinateDimension` / `geof:spatialDimension` → `xsd:integer`, `geof:isSimple` → `xsd:boolean`, `geof:geometryType` → the OGC Simple-Features geometry-class IRI (`sf:Point` etc.) — each delegating to the pure `sparq_geo::metadata` accessors; undefined cases (an empty geometry's dimensions, an unmapped collection's `sf:` class) return a `GeoError::Unsupported`-mapped per-row expression error rather than a fabricated value. sq-lsp7k

The opt-in `geof_aggregates` feature adds the GeoSPARQL 1.1 spatial aggregates `geof:aggBoundingBox`, `geof:aggConvexHull` and `geof:aggUnion`: `geof_aggregate_registry()` for SPARQL, and `sparq_geo::aggregates` as plain functions. Each turns the geometries of a group into one `geo:wktLiteral` in the CRS of the first member.

## Common recipes

**Find the region containing each city**

```rust
use sparq_geo::{GeoIndex, GeoIndexProvider};
use sparq_engine::with_spatial_index;
use std::sync::Arc;

let index = GeoIndex::build_with_predicates(&g, &[
    oxrdf::NamedNode::new("http://ex/loc").unwrap(),
    oxrdf::NamedNode::new("http://ex/area").unwrap(),
]);
let provider = Arc::new(GeoIndexProvider::new(index));
let rows = with_spatial_index(provider, || query_with_functions(&g,
  "PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
   SELECT ?city ?region WHERE {
     ?city <http://ex/loc> ?pt . ?region <http://ex/area> ?poly .
     FILTER(geof:sfWithin(?pt, ?poly)) }", &geof_registry())).unwrap();
```

Use `GeoIndex::build(&g)` for `geo:asWKT` and `geo:asGML`. The explicit list
replaces these predicates for both construction and updates. Keep the graph
in place after building the index. After updates, rebuild or apply the same
delta to the index and wrap it in a fresh provider.

A mandatory common-point relation between disconnected groups can use the
R-tree in either argument order. The same applies to
`geof:distance(?a, ?b, uom:metre) <= 100`, strict bounds and reversed
comparisons with a finite nonnegative radius, a metric unit and one indexed
side consisting of single points. For a few probe rows against a large
layer, the engine can skip grouping and check pairs directly. The provider
tests stored envelopes directly for small target sets. For larger sets it
tries the tree first and switches to direct checks when the walk would
visit more nodes than there are distinct indexed targets.
If the rows rule out the index, the engine reuses the evaluated groups.
Mandatory conjuncts can eliminate rows before the spatial join. The exact
spatial FILTER checks surviving candidates, including pairs with unindexed bindings.
Those conjuncts may call any registered `geof:` function, for example to keep
one side within a fixed region. A `BIND` in the same group is evaluated after the
join, for the pairs that are left.
An absent function registration, a different dictionary, or a filter or `BIND`
whose evaluation order matters keeps the ordinary plan.

With `geosparql_rewrite`, write the topology relation as a triple pattern. The
rewrite combines asserted matches with matches from the corresponding `geof:`
function. Each operand can carry `geo:asWKT` or `geo:asGML` directly, or link to a
geometry through `geo:hasDefaultGeometry` or `geo:defaultGeometry`.
`geo:hasGeometry` serves as a fallback when neither default link is present.
RCC8 functions return false for same-CRS pairs with a non-area operand.
Asserted RCC8 triples match regardless of the operand geometries.
When the engine's `params` feature is enabled, `PreparedQuery::bind` substitutes
parameters before expanding topology patterns. Each matching RDF triple contributes
one match before the rest of the query is evaluated.

```rust
let prepared = sparq_geo::geosparql_rewrite(
  "PREFIX geo: <http://www.opengis.net/ont/geosparql#>
   SELECT ?object WHERE { ?object geo:sfWithin <http://ex/region> }").unwrap();
let reg = geof_registry();
let r = sparq_engine::with_functions(&reg, || sparq_engine::query_prepared(&g, &prepared)).unwrap();
```

**Chain geometry-producing + relation functions in one expression:** `geof:envelope` / `geof:buffer` return a `geo:wktLiteral` that feeds straight back into another `geof:` call:
```sparql
FILTER(geof:sfWithin(?there, geof:buffer(?here, 400, uom:kilometre)))   # 400 km buffer
FILTER(geof:sfContains(geof:envelope(?poly), ?pt))
```

**Build an R-tree index and run k-NN / radius / intersection queries:**
```rust
use geo_types::Point;
use sparq_geo::{GeoIndex, parse_wkt_literal};

let index = GeoIndex::build(&graph);              // scans geo:asWKT + geo:asGML (+ hasGeometry ownership)
let near  = index.nearest(Point::new(2.35, 48.86), 5);            // Vec<(&Term, f64 metres)>
let ball  = index.within_distance(Point::new(2.35, 48.86), 50_000.0, Some(20)); // ≤50 km, top 20
let hits  = index.intersects(&parse_wkt_literal(
                "POLYGON((-1 48, 3 48, 3 49, -1 49, -1 48))").unwrap()); // Vec<&Term>
// Center is a CRS84 long/lat point; distances are great-circle metres, nearest first.
// Antimeridian-crossing balls are handled. Empty/non-geographic literals are skipped() not indexed.
```

**Keep the index in sync with graph updates (no rebuild):** apply the SAME batch to the graph, then to the index:
```rust
graph.apply_delta(&inserts, &deletes).unwrap();   // sparq_core::Graph, &[[Term;3]]
index.apply_delta(&graph, &inserts, &deletes);     // O(batch × log n); non-geo triples are a no-op
```

**Call geof: directly as Rust (no SPARQL engine, works with `--no-default-features`):**
```rust
use sparq_geo::{geof, geof::Unit, parse_wkt_literal};
let a = parse_wkt_literal("POINT(-0.1278 51.5074)").unwrap();
let b = parse_wkt_literal("POINT(2.3522 48.8566)").unwrap();
let km = geof::distance(&a, &b, Unit::Kilometre).unwrap();        // ≈ 343.6
let inside = geof::sf_within(&b, &parse_wkt_literal(
                "POLYGON((-1 42.5,7 42.5,7 51,-1 51,-1 42.5))").unwrap()).unwrap();
let eastern_edge = geof::max_x(&b).unwrap(); // coordinate in b's stored CRS
let empty = geof::is_empty(&b).unwrap();      // false; no CRS/unit decision involved
```

**Parse or serialise a GML literal (or dispatch parsing by datatype):** GML rides the same `GeoGeometry` as WKT, so it works everywhere a parsed geometry does. `to_gml_literal` emits the GML 3 Simple Features form and preserves CRS axis order:
```rust
use sparq_geo::{geof, geof::Unit, parse_gml_literal, parse_geometry_literal, vocab};
let london = parse_gml_literal(
    "<gml:Point><gml:pos>-0.1278 51.5074</gml:pos></gml:Point>").unwrap();
let paris  = parse_geometry_literal(           // dispatch by datatype IRI
    "<gml:Point><gml:pos>2.3522 48.8566</gml:pos></gml:Point>", vocab::GML_LITERAL).unwrap();
let km = geof::distance(&london, &paris, Unit::Kilometre).unwrap();   // ≈ 343.6 (== the WKT twin)
let london_gml = london.to_gml_literal();       // valid geo:gmlLiteral lexical form
assert_eq!(parse_gml_literal(&london_gml).unwrap(), london);
```
In SPARQL, a `"…"^^geo:gmlLiteral` object is accepted by every `geof:` function exactly like a `geo:wktLiteral`, and attaching geometry via `geo:asGML` makes it indexable by `GeoIndex::build` alongside `geo:asWKT`.

**Reproject a projected literal into CRS84 (opt-in `reproject` feature):**
```rust
// Cargo: sparq-geo = { path = "...", features = ["reproject"] }
use sparq_geo::reproject::{to_crs84, to_crs84_lex};
let crs84 = to_crs84_lex(
  "<http://www.opengis.net/def/crs/EPSG/0/27700> POINT(530000 180000)").unwrap();
// British National Grid → CRS84 long/lat; then index / metric-distance it.
```

### Combine the geometries of a group (`geof_aggregates` feature)

The outline of each region, from the shapes of its districts:

```rust
let r = sparq_engine::with_functions(&geof_registry(), || {
    sparq_engine::query_with_aggregates(&g, r#"
        PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
        SELECT ?region (geof:aggUnion(?w) AS ?outline) (geof:maxY(geof:aggBoundingBox(?w)) AS ?north)
        WHERE { ?district <http://ex/region> ?region ; <http://ex/shape> ?w }
        GROUP BY ?region"#, &sparq_geo::geof_aggregate_registry())
})?;
```

`with_functions` is only needed because the query also calls `geof:maxY`.

## Gotchas / feature flags / prerequisites

- **`engine` feature (default ON)** pulls in `sparq-engine` and exposes `geof_registry()`. Disable default features (`default-features = false`) for the pure geometry library (WKT literals, `geof::*` as plain Rust, `GeoIndex`) with no engine in the dependency graph — `geof_registry` / the registry then do not exist. The crate-level README front page (whose quickstart is a runnable doctest driving `geof_registry`) is attached only when `engine` is on (sq-wo5jw); the engine-less build gets a short pure-geometry crate doc, and the gating `sparq-geo pure-geometry (--no-default-features)` feature-matrix lane keeps that state (build/tests/doctests/clippy) green.
- **`reproject` feature (OFF by default)** adds the `reproject` module (pure-Rust `proj4rs`). It ships only a **small curated EPSG table**: projected 27700 (British National Grid), 3857 (Web Mercator), 2154 (Lambert-93), 25832/25833 (ETRS89 UTM 32/33N), and WGS84 UTM zones 326xx/327xx; plus geographic 4258 (ETRS89), 4269 (NAD83), 4283 (GDA94), 4171 (RGF93), 4490 (CGCS2000) — degree-valued, written LAT/LONG per the EPSG registry (`geographic_axis_order`), axis-normalised + datum-shifted into CRS84 by `to_crs84` (datums treated as WGS84-coincident, metre-level; sq-ove). NAD27 (4267) is deliberately unsupported (needs NADCON grids). The additional opt-in **`epsg_full` feature** (implies `reproject`; sq-248) embeds the full EPSG registry — the CC0 `crs-definitions` crate's proj4 strings, ~6k codes — as a FALLBACK behind the curated table (curated entries always win). The fallback stays honest: registry definitions needing shift grids we don't ship (`+datum=NAD27`, real `+nadgrids=` files) or carrying NO datum info on a non-WGS84-coincident ellipsoid are still refused, and registry `+proj=longlat` codes are assumed EPSG lat/long axis order. A PROJECTED registry entry is accepted only when its WKT's first two `AXIS[…,DIRECTION]` nodes match the directions its own PROJ.4 `+axis=` parameter declares to proj4rs (absent = easting/northing) — so easting/northing entries and the 29 explicitly axis-tagged ones (the southern-African Gauss conformal "Lo" grids, `+axis=wsu`; EPSG:8352, `+axis=swu`) are evaluated verbatim, while a no-AXIS export (Poland CS92, the ETRS89 "(N-E)" UTM variants, the Gauss-Krüger families), a transposed `NORTH,EAST` pair, or a WKT/PROJ.4 disagreement stays refused rather than silently transposed (issue #3752). Any other code is `GeoError::Unsupported`.
- **`topology_index` feature (OFF by default)** adds `GeoIndex::within_region_literals` and `contains_region_literals`: the index window-scans a geographic constant region's AABB, prepares that constant once, then DE-9IM-refines every candidate. These methods return the exact, deduplicated literal set for `sfWithin(literal, region)` / `sfContains(region, literal)`; empty and non-geographic constants return an empty set. The feature ALSO lights the engine's exact-candidate seam (a weak `sparq-engine?/spatial-exact-pushdown` feature edge): `GeoIndexProvider::candidates_exact` certifies this exact set to the engine, which then SKIPS the residual DE-9IM FILTER for certified rows — see the pushdown bullet below. sq-lk3aw.4
- **In SPARQL, every `geof:` failure is a per-row EXPRESSION error, not a hard query error**: a wrong datatype (must be a `geo:wktLiteral` **or** `geo:gmlLiteral`), unparseable WKT/GML, CRS mismatch, unknown unit IRI, or an unsupported operand combo drops the row in a `FILTER` / leaves the variable unbound in a `BIND` — the query still succeeds. But an **unregistered** `geof:` IRI (e.g. `geof:gmlToWkt`, which is not implemented) is the engine's usual hard "unsupported SPARQL function" error.
- **Relations are PLANAR DE-9IM** (via `geo`'s `Relate`) in coordinate/degree space, not geodesic. Two cases get the matrix from an exact calculation in `relation.rs` instead: a `GEOMETRYCOLLECTION`, because `geo` takes overlapping parts one by one, and operands that run through a place where the other one crosses or touches itself, because `geo` rounds such places. A point on the common border of two parts of a collection is inside it. A line without a length counts as a point, and a point where an even number of lines end is no boundary. The hand-curated `tests/ogc_compliance_ratchet.rs` ratchet pins the exact DE-9IM truth value of every `sf*`/`eh*`/`rcc8*` relation over point/line/polygon/`MULTI*` operands in both orders (floor rises only with genuinely-passing assertions). `geof:distance` with metric units (`metre`/`kilometre`/`mile`) requires a geographic CRS (CRS84/EPSG:4326) and is **exact haversine for point↔point and point↔extended geometry** (spherical closest point via `HaversineClosestPoint`). **Extended↔extended geometry** uses **vertex-HaversineClosestPoint iteration** (sq-lk3aw.3): for each vertex of each operand the haversine distance to the nearest point on the other geometry is computed; the minimum is returned. This resolves the prior equirectangular projection distortion and is exact when the closest pair involves at least one vertex (the common case). Remaining approximation: interior-of-segment↔interior-of-segment closest pairs, bounded by vertex arc spacing — uncommon for typical GeoSPARQL geometries; a continent-spanning differential test (`tests/distance_differential.rs`) pins this to ≤ 1 % vs a Geodesic (WGS84 Karney) oracle. `geof:buffer` in metric units still uses a local equirectangular frame centred on the geometry's bounding box. `Unit::Degree`/`Radian` measure euclidean coordinate-space distance.
- **Metric measurements are LOCAL-PLANAR.** `geof:metricArea`, `metricLength`, and `metricPerimeter` require CRS84/EPSG:4326 and use the same bounding-box-centred equirectangular metre frame as metric `buffer`; distortion grows with geographic extent and towards the poles. `metricArea` accepts polygonal inputs (holes subtracted; degenerate rings return zero), while `metricLength` / `metricPerimeter` accept curves and polygonal boundaries; all three sum over the parts of a collection that have one; dimensionally undefined inputs return `GeoError::Unsupported`. This strict unsupported dispatch intentionally follows the crate's honest-error policy, including `metricArea(POINT)`, rather than manufacturing a numeric result. `geof:centroid` returns a point in the input CRS; geographic inputs use that same frame and other CRSs use their coordinate space. sq-lsp7k.18
- **Simplification uses coordinate-space Douglas–Peucker.** `geof:simplify(g, tolerance)` preserves the input CRS and retains only input vertices. Non-positive tolerances, points, multipoints, and two-vertex lines are unchanged. Line strings and polygon rings use `geo`'s Ramer–Douglas–Peucker implementation; it is not topology-preserving, so a simplified polygon can be invalid. Rectangles, triangles, geometry collections, and non-finite positive tolerances return `GeoError::Unsupported`. sq-lsp7k.23
- **Spatial aggregates need a geometry for every member.** If a member of the group has no value, isn't a geometry or is in another CRS, the aggregate has no value, as for `SUM` in the SPARQL specification. Leave out solutions without a geometry with `FILTER(BOUND(?w))`. An empty group has no value either. `geof:aggUnion` dissolves polygons, but keeps overlapping curves, like `geof:union`; all polygons of a group together have to stay within the limits for one overlay. `geof:aggBoundingCircle`, `geof:aggCentroid` and `geof:aggConcaveHull` are not implemented. The server doesn't offer the aggregates.
- **Set ops cover the point/line/polygon matrix, and collections part by part.** Everything with a polygon uses `i_overlay` on a lattice sized to the operands. Operand ordinates come back unchanged when they are decimals and the operands span at most about 2 × 10^9 units of their longest decimal expansion, such as 200 degrees at seven decimals; otherwise ordinates are rounded to about 2^-30 of the extent. New crossing vertices are rounded to the lattice, which holds as many decimal places as fit (seven to nine digits across the extent). Where the operands meet, a vertex within two lattice cells of an edge is taken to lie on it, so a gap or sliver up to about four cells thick can disappear. A cell is about 2^-30 of the extent, or a few units in the last place of the largest ordinate if that is more. The result is not validated: where many edges almost coincide it can, rarely, be invalid. Point and line cases include **1-D set subtraction** (`line−line`, `line−polygon` and their `symDifference`), done via `i_overlay`'s string-line clip plus a linear-referencing collinear-overlap subtraction (point-set semantics: crossing points are measure-zero, so `line−line` drops only collinear overlaps; `line−polygon` keeps the line strictly outside the polygon closure; `polygon−line/point` is unchanged). **`intersection` returns every common point**, so it is empty exactly when `sfDisjoint` holds, up to rounding: two parcels that share a border give a `LINESTRING`, two that meet in a corner a `MULTIPOINT`, and operands that share a surface and also touch elsewhere a `GEOMETRYCOLLECTION`. `metricArea` and `metricLength` add up the parts of a collection. Full operand matrix in the "Set-operation operand matrix" section below.
- **Complex input is an ordinary error.** Coordinates must be finite and at most `1e50` in magnitude (those under `1e-50` are read as zero), an arc makes less than two turns, and GML elements nest at most 128 deep. The set operations, the relations, `geof:buffer`, and `geof:simplify` return `GeoError::Unsupported` for geometries whose segments are too many or meet too often, also once their crossings are rounded to the grid of the overlay; `crates/sparq-geo/src/crossings.rs` has the numbers. So does `geof:distance` in metric units between two geometries that do not intersect if the product of their vertex counts is above 16,000,000, so a point or a small geometry against a very detailed one is fine. In degrees or radians, two very detailed geometries are an error only if the check whether they meet, or the search for their closest parts, takes too long, which separate outlines do not reach. A line clipped to a polygon that it never enters costs the product of their vertex counts, without a limit. `geof:buffer` of a line, or of a collection with one, also rejects a radius below `2^-25` of the extent of the geometry. Parts of an overlay or a buffer that are thinner than about `2^-30` of its extent are not kept reliably, and can give a wrong area. A wide buffer of a detailed outline can also be above the limit; simplify the outline first.
- **`GeoIndex` only indexes geographic-CRS, non-empty geometries** reached via the configured predicates, by default `geo:asWKT` or `geo:asGML` (default graph + named graphs), with the indexed *entity* resolved through `geo:hasGeometry` / `geo:hasDefaultGeometry` when present (else the serialization subject itself). Other CRSs, empties, non-geometry-typed objects, and unparseable WKT/GML are counted in `index.skipped()` and excluded — check it to detect mis-typed data. `intersects` also requires a geographic-CRS argument.
- **Spatial FILTER pushdown (`SpatialProvider` seam) is a candidate SUPERSET, never a filter.** Wrap a `GeoIndex` as `GeoIndexProvider::new(index)` and install it with `sparq_engine::with_spatial_index(Arc<dyn SpatialProvider>, || …)` (alongside `with_functions(&geof_registry(), …)`): the engine recognises a pushable FILTER — any `geof:sf*`/`eh*`/`rcc8*` relation except the disjointness tests (`sfDisjoint`, `ehDisjoint`, `rcc8dc`) between a geometry variable and a constant `geo:wktLiteral`, in either operand order, and `geof:distance(?g, pt, unit) OP r` with `OP ∈ {<,<=}` (metric units only; `>`/`>=` is an unbounded exterior and stays post-hoc) — asks the provider for the candidate literals over the geometry variable, restricts rows to them, and still runs the EXACT `geof:` FILTER. Results are byte-identical to running without the index; only fewer geometries are exact-checked. **Answer-safety:** a binding the index has NO opinion on (bound via a non-`geo:asWKT` predicate, a non-geographic CRS, a different graph, …) is NEVER dropped — it is kept for the exact FILTER. The keep decision is made at the ID level: `SpatialProvider::indexed_ids(dict_ptr)` (backed by `GeoIndex::indexed_ids_for`) returns the indexed-literal id-set as an `Arc<FxHashSet<Id>>` ONLY when `dict_ptr` (`std::ptr::from_ref(graph.dict()) as usize`) matches the dict the index was built over — a pure integer-lookup fast path that avoids per-row `Term` materialisation; on any dict mismatch it returns `None` and the engine falls back to the per-row `is_indexed(&Term)` check (always correct). Rebuild or `apply_delta` the inner index on data change and wrap afresh. sq-7jt80
- **EXACT-candidate pushdown (`spatial-exact-pushdown` engine feature, OFF by default; driven by sparq-geo's `topology_index`) may SKIP the residual `geof:` FILTER — but ONLY for provider-CERTIFIED rows.** For the within-region orientations — `geof:sfWithin(?g, REGION)` and `geof:sfContains(REGION, ?g)`, Simple Features converses — the engine first asks `SpatialProvider::candidates_exact(SpatialExactQuery::WithinRegion)`: a `Some(v)` CERTIFIES `v` is EXACTLY the indexed bindings satisfying the predicate (no false positives/negatives over the indexed universe — a strictly stronger contract than `candidates`' superset). Rows are restricted to `certified ∪ not-indexed`; the residual FILTER is skipped only when EVERY surviving row is certified (then it is provably an identity). **Soundness invariant: a NOT-indexed binding is never certified — if any survives, the residual FILTER still runs (identity on certified rows, sole judge of the rest).** Every other relation and operand order, including the converse `geof:sfWithin(REGION, ?g)` / `geof:sfContains(?g, REGION)`, is never certified and always takes the superset path, as does declining (`None`, the default). Differentials: `sparq-engine/tests/spatial_exact_pushdown.rs` (mock, mutation-checked) + `sparq-geo/tests/exact_pushdown.rs` (end-to-end, zero residual DE-9IM checks on an all-indexed corpus). sq-lk3aw.4
- **`geo:gmlLiteral` rides the SAME pipeline as WKT.** GML literals use the OGC **GML Simple-Features geometry profile** (`parse_gml_literal`): `gml:Point`/`LineString`/`Polygon` (exterior + interior rings)/`MultiPoint`/`MultiCurve`/`MultiSurface`, both GML 3 (`gml:pos`/`posList`/`exterior`) and GML 2 (`gml:coordinates`/`outerBoundaryIs`) spellings, namespace-prefix-agnostic, with `srsName`→CRS (URN/`EPSG:` forms; EPSG:4326 axis swap) matching the WKT path. `GeoGeometry::to_gml_literal` emits the GML 3 forms for the same six geometry classes, including holes and aggregates, with the inverse EPSG:4326 swap. sq-i3wb5. An **empty** lexical form (or a member-less aggregate such as `<gml:MultiPoint/>` / `<gml:MultiGeometry/>`) is the empty geometry (OGC R16), the GML twin of the empty `wktLiteral`. A `geof:` call may mix a GML and a WKT argument. **Beyond GML-SF (parsed additively into the same 2-D model):** `gml:Envelope` (`gml:lowerCorner`/`upperCorner` → the 5-point bbox `Polygon`); arc-segment `gml:Curve`/`gml:Surface` — `gml:LineStringSegment` (linear) plus `gml:Arc`/`gml:ArcString`/`gml:CircularArcByCenterPoint`, **densified** to a polyline at a fixed `5°`-per-chord step (`gml::ARC_STEP_DEG`); this is an APPROXIMATION (no circular-arc type in `geo_types`), so densified topology/length/area are accurate only to that resolution; and `srsDimension="3"` coordinates, whose Z ordinate is parsed then **projected out** (the model is 2-D). **Still deferred (clean `GeoError::Unsupported`):** tessellated `gml:Triangle`/`gml:TIN` patches and non-circular (elliptic/clothoid) arc interpolations.
- **No RIF/`geor:` query rewriting, no `.hdt` write-out.** This is the GeoSPARQL *core*; see the crate's open beads (`bd list -l area:sparq-geo`) for the boundary.
- **Server wiring.** The opt-in `geo` feature (`cargo build -p sparq-server --features geo`) installs `geof_registry()` on every SPARQL endpoint via `with_functions`. The browser bundle works independently of the server.
- **Reuse the registry:** `geof_registry()` is clone-cheap (`Arc`-shared fns) and `Send + Sync` — build it once (e.g. a `OnceLock`) and share across queries and threads.
- **Constant-geometry parse caching (sq-lkrgi):** the registry parses geometry arguments through a small bounded PER-THREAD cache keyed by (datatype, exact lexical form), so a constant geometry in a `FILTER`/`BIND` — e.g. Geographica's ~100 KB polygon constants — is parsed **once per thread, not once per row**. Sound because a lexical form parses to the same geometry deterministically (no graph state feeds the parse; no invalidation needed); WKT and GML are keyed separately; parse FAILURES are never cached (each erroneous row re-errors, preserving per-row expression-error semantics). Bounded by entry count and total key bytes; the MRU entry is never evicted, so even a single over-budget constant stays resident.
- **Prepared-relate caching (sq-hq8t5):** the DE-9IM relation families (`sf*`/`eh*`/`rcc8*`/`relate`) additionally cache a **prepared** form of each REUSED operand (`geo::PreparedGeometry`'s indexed topology graph — edge R\*-tree + self-nodes) in the same per-thread cache entry, the structure Jena's prepared-`GeometryWrapper` cache reuses. Built **lazily on the entry's first warm relate lookup** — a cache hit is the proof of reuse; single-use per-row geometries never pay preparation — and evicted with its entry under the same bounds. Results are **byte-identical** to unprepared relates (a prepared operand only substitutes a precomputed, equal `GeometryGraph`); the exact calculation starts anew for each row; differential tests pin registry-vs-plain equality across all 24 relations, `geof:relate` patterns, every prepared/unprepared dispatch arm, and the CRS-mismatch/malformed-pattern error strings. Honest boundary: this removes the constant side's per-row graph rebuild only — the STREAMING side's graph is still built per row (inherent: each row geometry is new), and no Geographica re-measurement has been recorded yet (the sq-lkrgi probe + Geographica harvest are the follow-up).

## Set-operation operand matrix

The four point-set operations dispatch on operand dimension:

| operands | `intersection` | `union` | `difference` (a − b) | `symDifference` |
|---|---|---|---|---|
| polygon × polygon | ✅ overlay, plus shared edges and corners | ✅ overlay | ✅ overlay | ✅ overlay |
| point × point | ✅ shared points | ✅ MULTIPOINT | ✅ set subtraction | ✅ set sym-diff |
| point × line/polygon | ✅ points on the other | ✅ GEOMETRYCOLLECTION | ✅ points not on the other | ✅ (point−other) ∪ other |
| line × line | ✅ crossings + collinear overlaps | ✅ MULTILINESTRING | ✅ collinear-overlap subtraction | ✅ (a−b) ∪ (b−a) |
| line × polygon | ✅ line clipped to the polygon, plus touch points | ✅ GEOMETRYCOLLECTION | ✅ line outside the polygon | ✅ (line outside) ∪ polygon |
| polygon × line/point | (symmetric) | (symmetric) | ✅ polygon unchanged (measure-zero) | ✅ (symmetric) |
| collection × any | ✅ part by part | ✅ by dimension, surfaces dissolved | ✅ part by part | ✅ (a−b) ∪ (b−a) |

Results serialise back to `geo:wktLiteral` for both WKT and GML operands.
A polygon overlay with one surface returns `POLYGON`, and a surface boundary with
one ring returns `LINESTRING`; several parts return the `MULTI*` type. `geof:buffer`
always returns `MULTIPOLYGON`. `geof:convexHull` is a `POINT` or a `LINESTRING` if all
points are in one place or in one line. Overlay shells wind counter-clockwise and holes clockwise, as in Simple
Features and GeoJSON, and overlays keep the vertices where operand boundaries meet.

Line/line and line/polygon **unions** are plain set-unions (not noded/dissolved). **Roll-your-own + upstream:** `geo 0.33`'s `BooleanOps` overlays only polygons, so the line cases are done locally (`i_overlay`'s `StringOverlay` + an in-crate linear-referencing subtraction); a `geo`-side `LineString` difference is queued upstream for [georust/geo](https://github.com/georust/geo) (bead `sq-fxv3`). GML's parser is likewise a roll-your-own profile (no maintained pure-Rust GML *geometry* crate exists) queued for [georust](https://github.com/georust) (bead `sq-zy0`).

## Benchmarking the geo surface <!-- sq-hmd7l.29 -->

- **Per-commit HARD gate:** `bench/geo/run.sh` (fixed 100k-point CRS84 corpus; result-set-size +
  compliance counts asserted vs `bench/geo/expected.tsv` — COUNTS-NOT-COORDINATES).
- **Same-box competitor comparison:** `scripts/bench/geo-same-box.sh` (vs jena-fuseki-geosparql;
  opt-in `GEO_GEOGRAPHICA=1` adds the real-world part of Geographica — pinned recipe
  `bench/geo/geographica.sh`, pinned queries `bench/geo/queries-geographica/`). No timing is
  trusted without result-set-size agreement per query; see `bench/geo/README.md`.
- **Ad-hoc query timing:** `bench_geo query <corpus.nt> <query.rq> [iters]` (the crate example,
  default `engine` feature) — in-process `query_with_functions` + `geof_registry()`, emitting
  `name\tcount\tus`. `q28` and `q29` of Geographica also need `--features geof_aggregates`.
- **External compliance corpus:** the fixture-gated `geosparql_benchmark` test runs
  every scored query from OpenLinkSoftware/GeoSPARQLBenchmark through the engine,
  with RDFS materialization and the opt-in accessor and query-rewrite features.
  Fetch the default pinned revision with
  `bash crates/sparq-geo/fetch-geosparql-benchmark.sh`, then run:

  ```sh
  cargo test -p sparq-geo --features geosparql_rewrite,geof_accessors \
    --test geosparql_benchmark -- --nocapture
  ```

  `GEOSPARQL_BENCHMARK_DIR` selects an existing repository checkout without
  modifying it (default: `crates/sparq-geo/tests/fixtures/geosparql-benchmark`).
  Without that override, `GEOSPARQL_BENCHMARK_PIN` selects a revision; the fetch
  script defaults to `879e0746e74c1327f74e57366104bcf1a6d63fb1`, and `HEAD` selects
  current upstream. A clean cache at the full pinned commit needs no fetch;
  mutable refs such as `HEAD` are refreshed. Absent default fixtures skip the test; a missing explicit
  directory or an incomplete corpus fails. Fixtures are external and gitignored.
  The shared pass floor is in `sparq-conformance-floors`; the hand-curated
  `ogc_compliance_ratchet` remains a separate suite.

  `SPARQ_EARL_OUT=/path/outcomes.tsv` writes one query-id and `passed`/`failed`
  outcome per query. `bash crates/sparq-geo/earl-report.sh [OUT_DIR]` generates
  `results.md` (requirement/query pass/fail table) and `sparq-geosparql-earl.ttl`
  via `scripts/earl-report.py`. Its default output is `target/earl/geo`; its
  default suite revision is upstream HEAD, with the same pin/directory overrides.
  `GSB_DEBUG=query-r19` prints actual and expected answers for matching failures
  (unset by default). Comparison follows upstream's ordered variables and rows,
  term metadata and lexical values, WKT space/newline removal and lowercasing,
  GML XML canonicalization without comments, and numbered alternative answers.
  Numeric rounding, geometry equivalence and reordered rows are not accepted.
  At the pinned revision, the empty WKT/GML literal equality queries (R13/R16),
  default-SRS query (R11), and axis-order query (R12) pass.

  **Known benchmark gaps.** Some topology-property queries still differ from the
  published answers. For example, the rewrite derives self-intersection for a
  nonempty polygon and considers default links added by RDFS materialization.
  The benchmark omits some of those bindings. RDFS closure also adds
  geometry-property solutions absent from some expected answers.

  In R19, the hull, intersection, union, difference and symmetric-difference
  answers have the same vertices as sparq's but wind shells clockwise. The
  distance answers differ in spelling (`0.0`) and value: under the crate's
  spherical model, the expected distances from C to G and E exceed the distances
  between known points on those geometries. The buffer queries request ten
  metres, but the reference buffers extend ten degrees beyond the input bounds.
  The envelope answers use `BOX`, `ENVELOPE` or malformed polygons. GML
  answers use the GeoSPARQL ontology's `gml` IRI as their XML namespace.
  These mismatches do not by themselves establish an incorrect geometry: the
  benchmark compares serialization, not spatial equivalence. This community
  corpus is not an official OGC ETS and passing it does not confer certification.

  The `gsb_compliance` example uses the same `crates/sparq-geo/fetch-geosparql-benchmark.sh`
  recipe; pass `"$GSB/src/main/resources"` when `GSB` holds its returned checkout.
  It reports the benchmark's requirements-weighted score and runtime configuration matrix;
  the new ratchet and reports use test counts only.

## See also

- `http-server` / `sparql-query` sibling skills for running the engine and writing SPARQL.
- `hdt-format` and `fused-decompress-parse` for getting RDF into the `Graph` that `GeoIndex::build` and `geof_registry()` operate on.
