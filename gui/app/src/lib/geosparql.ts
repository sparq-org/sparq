import { askValue, type GeoDataset } from "@sparq/client";

import { triplePattern } from "./explore-query.js";
import { GEO } from "./geo-points.js";

const prefix = `PREFIX geo: <${GEO}>
PREFIX geof: <http://www.opengis.net/def/function/geosparql/>
PREFIX uom: <http://www.opengis.net/def/uom/OGC/1.0/>`;

export const GEO_SAMPLE = `@prefix geo: <${GEO}> .
@prefix ex: <https://example.org/london/> .
ex:westminster geo:hasGeometry ex:station .
ex:station geo:asWKT "POINT(-0.125 51.501)"^^geo:wktLiteral .
ex:eye geo:hasGeometry ex:wheel .
ex:wheel geo:asWKT "POINT(-0.1195 51.5033)"^^geo:wktLiteral .
ex:tower geo:hasGeometry ex:bridge .
ex:bridge geo:asWKT "POINT(-0.0754 51.5055)"^^geo:wktLiteral .
ex:river geo:asWKT "LINESTRING(-0.122 51.498, -0.121 51.503, -0.117 51.508, -0.107 51.510)"^^geo:wktLiteral .
ex:centre geo:hasGeometry ex:box .
ex:box geo:asWKT "POLYGON((-0.132 51.496, -0.111 51.496, -0.111 51.512, -0.132 51.512, -0.132 51.496))"^^geo:wktLiteral .`;

const triple = triplePattern({ kind: "all" });
const geometries = `${triple("?resource", "?property", "?geometry")}
  FILTER(DATATYPE(?geometry) IN (geo:wktLiteral, geo:gmlLiteral))`;

export function inspectGeo(dataset: GeoDataset) {
  const ask = `PREFIX geo: <${GEO}> ASK { ${geometries} }`;
  const hasGeometry = askValue(JSON.parse(dataset.query(ask, false)));
  if (hasGeometry === null) throw new Error("Expected a boolean ASK result for the geometry check.");
  return { dataset, hasGeometry };
}

export const GEO_EXAMPLES = [
  {
    label: "Geometries",
    sparql: `PREFIX geo: <${GEO}>
SELECT DISTINCT ?resource ?geometry WHERE {
  ${geometries}
} ORDER BY ?resource`,
  },
  {
    label: "Distance",
    sparql: `${prefix}
SELECT DISTINCT ?resource ?metres ?geometry WHERE {
  ${geometries}
  BIND(geof:distance(?geometry, "POINT(-0.125 51.501)"^^geo:wktLiteral, uom:metre) AS ?metres)
} ORDER BY ?metres ?resource`,
  },
  {
    label: "Spatial join",
    sparql: `${prefix}
SELECT DISTINCT ?resource ?region ?geometry ?area WHERE {
  ${geometries}
  ${triple("?region", "?p", "?area")}
  FILTER(STR(geof:geometryType(?area)) = "http://www.opengis.net/ont/sf#Polygon")
  FILTER(?resource != ?region && geof:sfWithin(?geometry, ?area))
} ORDER BY ?resource`,
  },
  {
    label: "Buffer",
    sparql: `${prefix}
SELECT DISTINCT ?resource ?geometry ?buffer WHERE {
  ${geometries}
  FILTER(STR(geof:geometryType(?geometry)) = "http://www.opengis.net/ont/sf#Point")
  BIND(geof:buffer(?geometry, 250, uom:metre) AS ?buffer)
} ORDER BY ?resource`,
  },
  {
    label: "Topology property",
    sparql: `PREFIX geo: <${GEO}>
SELECT DISTINCT ?feature ?region ?geometry WHERE {
  ?feature geo:sfWithin ?region .
  ?feature (geo:hasGeometry|geo:hasDefaultGeometry)/geo:asWKT ?geometry .
  ?region (geo:hasGeometry|geo:hasDefaultGeometry)/geo:asWKT ?area .
  FILTER(?feature != ?region)
} ORDER BY ?feature`,
    topology: true,
  },
];
