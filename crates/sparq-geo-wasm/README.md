# sparq-geo-wasm

Run [GeoSPARQL](../sparq-geo/README.md) on a graph in the browser. The workbench and
the capability demo load this bundle on demand. It is separate from the default
[engine bundle](../sparq-wasm/README.md) and is built from the workspace only.

## 🚀 Quickstart

Run `npm run build:geo-wasm` in `js/`. Serve the generated `pkg/` files together.

```js
import init, { GeoDataset } from "./sparq_geo_wasm.js";
await init();

const geo = "http://www.opengis.net/ont/geosparql#";
const data = new GeoDataset(
  `<urn:paris> <urn:location> "POINT(2.35 48.86)"^^<${geo}wktLiteral> .`,
  "turtle",
);
try {
  const answer = JSON.parse(data.query("SELECT ?g { ?s <urn:location> ?g }", false));
  const { value, datatype } = answer.results.bindings[0].g;
  console.log(data.shape(value, datatype)); // { type: "Point", coordinates: [2.35, 48.86] }
} finally {
  data.free();
}
```

## ✨ Features

- `new GeoDataset(data, format)` parses the RDF once. Use `turtle`, `ntriples`, `trig`
  or `nquads`. Named graphs stay available through `GRAPH`.
- `query(sparql, topologyProperties)` returns a SPARQL Results JSON string for SELECT
  or ASK. The `geof:` registry includes geometry accessors. Pass `true` to compute
  topology properties such as `?a geo:sfWithin ?b` from the features’ geometries.
  With `false`, that pattern matches asserted triples. Graph queries throw an error.
- `shape(value, datatype)` takes the lexical form and full datatype IRI of a WKT or
  GML literal. It returns a GeoJSON geometry object in longitude, latitude order.
  It checks geographic and Web Mercator bounds and verifies a round trip for
  other supported projections, including WGS84 UTM. This does not check each
  projection’s area of use. A line across the antimeridian keeps its points, so a plain
  longitude and latitude plot draws it across the whole map. Unknown CRSs and empty geometries throw an error.
  GML 2 `coordinates` needs the default separators and a consistent tuple width.
  Drawing uses the first two ordinates. EPSG:4326 URNs are latitude first,
  while the legacy `epsg.xml#4326` URL uses longitude first.
  A literal may use up to 1 MiB and 10,000 points across all rings and members.
- `free()` releases the dataset. Create a fresh instance when the RDF changes.

## 📚 Learn more

- [GeoSPARQL guide](../../skills/geosparql/SKILL.md) covers functions, coordinate
  systems and the native spatial index.
- [Native tests](src/tests.rs) and [wasm tests](tests/web.rs) check the site sample
  against the engine and the native index.

## License

[MIT](../../LICENSE).
