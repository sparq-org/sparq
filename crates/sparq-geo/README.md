<!-- sq-inzv: README brought to template. -->
# sparq-geo

<p>
  <a href="../../LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT"></a>
</p>

Opt-in GeoSPARQL 1.0/1.1 core for [sparq](https://github.com/sparq-org/sparq):
geometry-literal parsing and serialisation, `geof:` functions, and an R-tree `GeoIndex`.

The optional [`sparq-geo-wasm`](../sparq-geo-wasm/README.md) bundle runs `geof:` queries and
topology rewrites in the browser and converts WKT and GML to GeoJSON for drawing.
Use `gml::parse_gml_for_drawing` then `reproject::to_crs84_for_drawing` to plot GML.
Geometry wraps the [`wkt`](https://crates.io/crates/wkt) / [`geo`](https://crates.io/crates/geo)
stack; the index wraps [`rstar`](https://crates.io/crates/rstar). GML has no maintained
pure-Rust geometry parser, so this crate ships a focused GML-SF parser
([`src/gml.rs`](src/gml.rs), on `quick-xml`), with an upstream `gml-geometry` proposal
prepared for [georust](https://github.com/georust) (bead `sq-zy0`).

## 🚀 Quickstart

`geof_registry()` (default-on `engine` feature) packages every implemented `geof:`
function as a [`sparq_engine::FunctionRegistry`](../../docs/extension-functions.md), so
they run inside real SPARQL `FILTER`/`BIND`:

```rust
# fn main() -> Result<(), String> {
use sparq_core::Graph;
use sparq_engine::query_with_functions;
use sparq_geo::geof_registry;

# let ttl = "<http://ex/london> <http://ex/loc> \"POINT(-0.1276 51.5074)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral> .\n<http://ex/paris> <http://ex/loc> \"POINT(2.3496 48.8530)\"^^<http://www.opengis.net/ont/geosparql#wktLiteral> .";
let g = Graph::load_str(ttl, "turtle")?;
let r = query_with_functions(&g, r#"
    PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
    PREFIX uom:  <http://www.opengis.net/def/uom/OGC/1.0/>
    SELECT ?city WHERE {
      <http://ex/london> <http://ex/loc> ?here .
      ?city <http://ex/loc> ?there .
      FILTER(geof:distance(?here, ?there, uom:kilometre) < 400)
    }"#, &geof_registry())?;
# let _ = r;
# Ok(()) }
```

The `geof::*` / `geof::lex::*` plain-Rust API and the R-tree `GeoIndex`
(`within_distance` / `nearest` / `intersects_wkt`) are also available directly.

## ✨ Features

- **OGC conformance scoreboard** — 45 `geof:` IRIs cover topology, measurements,
  centroid, simplification, geometry/set operations, and `getSRID`. Sparq's own
  [requirement probes](tests/ogc_geosparql_requirements.rs) pass all R1–R30.
  The [DE-9IM ratchet](tests/ogc_compliance_ratchet.rs) pins `sf*`/`eh*`/`rcc8*`
  results for point, line, polygon, and multipart operands in both orders.
- **External compliance benchmark** — the fixture-gated [`geosparql_benchmark`](tests/geosparql_benchmark.rs) runner executes the upstream corpus separately from the hand-curated probes.
  See the [skill](../../skills/geosparql/SKILL.md) for fetching, feature flags, EARL reporting, revision overrides and known gaps.
- **Geometry results** — polygon overlays return decimal operand coordinates unchanged,
  up to about nine digits across the extent, and wind shells counter-clockwise and holes
  clockwise. An overlay with one surface is a `POLYGON`; a single boundary ring is a `LINESTRING`. `geof:intersection` includes the borders and corners where shapes only touch. The opt-in `geof_aggregates` feature unites the geometries of a `GROUP BY` (`geof:aggUnion`, `aggBoundingBox`, `aggConvexHull`).
- **WKT and GML** — `geo:wktLiteral` and GML Simple Features `geo:gmlLiteral` can
  interoperate in one `geof:` call. Blank lexical forms represent empty geometries in
  CRS84. GML `Point` and `LineString` accept a blank `posList` without `count`
  or unprocessed DTD declarations. GML `MultiPoint` and `MultiCurve` omit empty
  members. Empty geometries have undefined dimensions and compare equal via
  `geof:sfEquals` in compatible CRSs. GML `srsDimension` applies to its subtree.
  `GeoGeometry::to_gml_literal` emits GML 3 Simple Features and preserves CRS axis order.
  The parser also converts `gml:Envelope` to a bounding polygon, approximates arcs
  (`gml:Arc`, `gml:ArcString`, and `gml:CircularArcByCenterPoint`) in `gml:Curve` and
  `gml:Surface` with a fixed `5°` step, and projects 3-D coordinates onto XY.
  Tessellated patches (`gml:Triangle` and `gml:TIN`) return `GeoError::Unsupported`. Out-of-range or very complex input is an error too ([limits](../../skills/geosparql/SKILL.md)).
- **CRS handling** — CRS84 (default) / EPSG:4326 (axis-order normalised); other CRS IRIs
  carried verbatim (relations valid within one CRS); opt-in CRS84 reprojection (pure-Rust
  proj4rs): a curated EPSG table (`reproject`) or the full EPSG registry (`epsg_full`).
- **RDFS/OWL entailment + query rewrite** — GeoSPARQL ontology entailment uses the
  generic `sparq-reason` closure. The **opt-in `geosparql_rewrite` feature** enables
  topology patterns such as `?f geo:sfWithin ?region` to match asserted and derived
  triples once each. [The rewrite](src/rewrite.rs) reads WKT or GML directly or via
  `geo:hasDefaultGeometry` or `geo:defaultGeometry`, with `geo:hasGeometry` as a fallback
  when neither default is linked. RCC8 functions require two area operands to
  return true, while asserted RCC8 triples match independently of geometry.
  Bindings precede expansion. Standard engine queries match ordinary RDF triples.
  The `ogc_query_rewrite_ratchet` test pins property-form behavior.
- **R-tree `GeoIndex`** — packed-STR `rstar` build over all graphs, with antimeridian-safe windows,
  incremental `apply_delta`, and opt-in prepared exact region scans via `topology_index` — which also certifies exact constant-region `sfWithin`/`sfContains` sets to the engine (`candidates_exact`), letting it skip the residual DE-9IM FILTER for indexed rows (sq-lk3aw.4).
- **Constant-geometry parse + prepared-relate caching** — geometry arguments resolve
  through a small bounded per-thread cache keyed by the exact lexical form: a constant
  `FILTER` polygon is parsed once per thread, not once per row (sq-lkrgi), and the
  DE-9IM relations lazily add a `geo::PreparedGeometry` per REUSED operand (sq-hq8t5).
  Results are byte-identical (differential-tested); parse failures are never cached.

**Distance accuracy.** Metric units measure great-circle distance on the GRS80 mean
sphere; point↔point and point↔extended geometry are exact haversine (spherical
closest-point). Extended↔extended geometry uses **vertex-HaversineClosestPoint
iteration** (sq-lk3aw.3): for each vertex of each geometry the haversine distance to
the nearest point on the other geometry is computed, resolving the prior equirectangular
projection distortion. Remaining approximation: interior-of-segment↔interior-of-segment
pairs (bounded by vertex arc spacing; uncommon for typical GeoSPARQL geometries).
`uom:degree`/`radian` measure coordinate-space distance. `geof:buffer` and the metric
area/length/perimeter functions use one local equirectangular frame; undefined
dimensions are errors, and `geof:centroid` preserves the input CRS. `geof:simplify`
uses coordinate-space Douglas–Peucker, retains input vertices, and preserves CRS. sq-lsp7k.18 / sq-lsp7k.23. Line/polygon
set-subtraction is rolled in-crate over `i_overlay`; a `LineString` difference is proposed
upstream to [georust/geo](https://github.com/georust/geo) (bead `sq-fxv3`).

## 📚 Learn more

- **How-to** — [`skills/geosparql/SKILL.md`](../../skills/geosparql/SKILL.md) (the full
  `geof:` IRI list, the set-operation operand matrix, and the index design). GeoSPARQL rewrites preserve query VERSION announcements and explicit evaluator conflicts; see the [EBV dialect contract](../../skills/sparql-query/ebv-dialects.md).
- **API reference** — `cargo doc -p sparq-geo --open` (not on crates.io/docs.rs).
- **Spec** — GeoSPARQL 1.0/1.1; the implemented requirement subset is pinned by
  [`tests/ogc_geosparql_requirements.rs`](tests/ogc_geosparql_requirements.rs).
- **Benchmark** — `cargo run --release -p sparq-geo --example bench_geo` (no figures
  baked in here, per the repo's no-hard-coded-performance-numbers rule); its `query`
  subcommand replays pinned `.rq` files (the Geographica family — `bench/geo/README.md`).
- **Contribute** — [`AGENTS.md`](../../AGENTS.md).

## License

[MIT](../../LICENSE).
