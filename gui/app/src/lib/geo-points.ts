// (#2701) Points for the Browse map: which statements carry a position, how a WKT point literal
// is read, and the flat longitude/latitude projection the panel draws. Pure and DOM-free.

import type { GeoShape, Position, SparqlBinding, SparqlTerm } from "@sparq/client";

import { resourcePattern, type Selection } from "./browse-query.js";
import { countOf, iriToken, triplePattern, valuesClause } from "./explore-query.js";
import { keyOfSparqlTerm } from "./inferred-facts.js";

const WGS84 = "http://www.w3.org/2003/01/geo/wgs84_pos#";
export const GEO = "http://www.opengis.net/ont/geosparql#";
const XSD_DOUBLE = iriToken("http://www.w3.org/2001/XMLSchema#double");

/**
 * Positions of the selected resources: `?lat`/`?long` from WGS84 vocabulary, or `?wkt` from a
 * `geo:wktLiteral` held directly or by the resource's geometry node. `?lats` and `?longs` count
 * the different numbers a resource has, since nothing says which latitude belongs to which
 * longitude when there are several.
 */
export function positionsQuery(
  { scope, filters, matches }: Selection,
  limit: number,
): string {
  const triple = triplePattern(scope);
  const wkt = `FILTER(DATATYPE(?wkt) = ${iriToken(`${GEO}wktLiteral`)})`;
  // Adding 0 writes equal numbers alike, so 10 and 10.0 are one latitude.
  const axis = (name: "lat" | "long") => `{
    SELECT ?s (SAMPLE(?value) AS ?${name}) (COUNT(DISTINCT ?number) AS ?${name}s) WHERE {
      ${triple("?s", iriToken(`${WGS84}${name}`), "?value")}
      BIND(COALESCE(${XSD_DOUBLE}(STR(?value)) + 0, STR(?value)) AS ?number)
    } GROUP BY ?s
  }`;
  const base = filters.length === 0 ? "" : `${resourcePattern(triple, filters, matches)}\n  `;
  return `SELECT DISTINCT ?s ?lat ?lats ?long ?longs ?wkt WHERE {
  ${base}{ ${axis("lat")} ${axis("long")} }
  UNION { ${triple("?s", "?geoP", "?wkt")} ${wkt} }
  UNION {
    ${valuesClause("hasGeometry", [`${GEO}hasGeometry`, `${GEO}hasDefaultGeometry`, `${GEO}defaultGeometry`])}
    ${triple("?s", "?hasGeometry", "?geometry")} ${triple("?geometry", iriToken(`${GEO}asWKT`), "?wkt")} ${wkt}
  }
} LIMIT ${limit}`;
}

export interface LatLong {
  lat: number;
  long: number;
}

/** Why a position is not drawn. */
export type SkipReason = "shape" | "crs" | "invalid" | "ambiguous";

/** A point or a coordinate needs far fewer characters; anything longer is not read as one. */
const MAX_POSITION_LENGTH = 1_000;

// Each pattern can match a text in one way only, so a text that does not fit fails in one pass.
const NUMBER = String.raw`[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?`;
const POINT_START = String.raw`^(?:<([^<>]*)>\s*)?POINT\s*(?:(ZM|Z|M)\s*)?\(`;
const POINT = new RegExp(
  String.raw`${POINT_START}\s*(${NUMBER})\s+(${NUMBER})(?:\s+(${NUMBER})(?:\s+(${NUMBER}))?)?\s*\)$`,
  "i",
);
const STARTS_POINT = new RegExp(POINT_START, "i");
// The part before the code is the version of the register.
const CRS84 = /^https?:\/\/www\.opengis\.net\/def\/crs\/OGC\/[^/]+\/CRS84$/i;
const EPSG_4326 = /^https?:\/\/www\.opengis\.net\/def\/crs\/EPSG\/[^/]+\/4326$/i;

function position(lat: number, long: number): LatLong | "invalid" {
  const ok = Math.abs(lat) <= 90 && Math.abs(long) <= 180;
  return ok ? { lat, long } : "invalid";
}

/**
 * A `geo:wktLiteral` point. Without a CRS, GeoSPARQL means CRS84 (longitude first); an explicit
 * EPSG:4326 is latitude first. Any other CRS is refused rather than drawn in the wrong place.
 */
export function parseWktPoint(lexical: string): LatLong | SkipReason {
  const text = lexical.trim();
  const m = text.length > MAX_POSITION_LENGTH ? null : POINT.exec(text);
  if (!m) return STARTS_POINT.test(text.slice(0, MAX_POSITION_LENGTH)) ? "invalid" : "shape";
  const [, crs, dimension, x, y, z, measure] = m;
  const extra = measure !== undefined ? 2 : z !== undefined ? 1 : 0;
  if (dimension && dimension.length !== extra) return "invalid";
  const [first, second] = [Number(x), Number(y)];
  if (crs === undefined || CRS84.test(crs)) return position(second, first);
  if (EPSG_4326.test(crs)) return position(first, second);
  return "crs";
}

const COORDINATE = new RegExp(`^${NUMBER}$`);

function coordinate(term: SparqlTerm | undefined): number {
  const text = term?.type === "literal" ? term.value.trim() : "";
  return text.length <= MAX_POSITION_LENGTH && COORDINATE.test(text) ? Number(text) : Number.NaN;
}

/** One place on the map and every resource there. */
export interface Place extends LatLong {
  key: string;
  resources: SparqlTerm[];
}

export interface PlaceSet {
  places: Place[];
  skipped: Record<SkipReason, number>;
}

/** Groups {@link positionsQuery} rows by position, so co-located resources stay reachable. */
export function collectPlaces(rows: readonly SparqlBinding[]): PlaceSet {
  const places = new Map<string, Place>();
  const seen = new Set<string>();
  const skipped: PlaceSet["skipped"] = { shape: 0, crs: 0, invalid: 0, ambiguous: 0 };
  for (const row of rows) {
    const resource = row["s"];
    if (!resource) continue;
    const wkt = row["wkt"];
    const point =
      wkt?.type === "literal"
        ? parseWktPoint(wkt.value)
        : countOf(row, "lats") > 1 || countOf(row, "longs") > 1
          ? "ambiguous"
          : position(coordinate(row["lat"]), coordinate(row["long"]));
    if (typeof point === "string") {
      skipped[point]++;
      continue;
    }
    const key = `${point.lat},${point.long}`;
    const id = `${key} ${keyOfSparqlTerm(resource)}`;
    if (seen.has(id)) continue; // both vocabularies can state the same position
    seen.add(id);
    const place = places.get(key);
    if (place) place.resources.push(resource);
    else places.set(key, { key, ...point, resources: [resource] });
  }
  // North-west first, which is also the arrow-key order.
  return {
    places: [...places.values()].sort((a, b) => b.lat - a.lat || a.long - b.long),
    skipped,
  };
}

/** The part of the world a map shows, in degrees. */
export interface MapView {
  west: number;
  east: number;
  south: number;
  north: number;
}

export const WORLD_VIEW: MapView = { west: -180, east: 180, south: -90, north: 90 };

/** Smallest side of a fitted view, so one point is not magnified without end. */
const MIN_SPAN = 0.02;

/** The view that holds every place with a margin, at the drawing's `aspect` (width / height). */
export function fitView(places: readonly LatLong[], aspect: number): MapView {
  if (places.length === 0) return WORLD_VIEW;
  let minLat = Infinity, maxLat = -Infinity, minLong = Infinity, maxLong = -Infinity;
  for (const { lat, long } of places) {
    minLat = Math.min(minLat, lat);
    maxLat = Math.max(maxLat, lat);
    minLong = Math.min(minLong, long);
    maxLong = Math.max(maxLong, long);
  }
  const midLat = (minLat + maxLat) / 2;
  const midLong = (minLong + maxLong) / 2;
  let height = Math.max((maxLat - minLat) * 1.25, MIN_SPAN);
  let width = Math.max((maxLong - minLong) * 1.25, MIN_SPAN);
  if (width / height < aspect) width = height * aspect;
  else height = width / aspect;
  if (width >= 360 || height >= 180) return WORLD_VIEW;
  // Slide the window back inside the world instead of drawing latitudes past a pole.
  const slide = (mid: number, span: number, limit: number) =>
    Math.min(Math.max(mid, span / 2 - limit), limit - span / 2);
  const long = slide(midLong, width, 180);
  const lat = slide(midLat, height, 90);
  return { west: long - width / 2, east: long + width / 2, south: lat - height / 2, north: lat + height / 2 };
}

export function project(
  { lat, long }: LatLong,
  view: MapView,
  width: number,
  height: number,
): { x: number; y: number } {
  return {
    x: ((long - view.west) / (view.east - view.west)) * width,
    y: ((view.north - lat) / (view.north - view.south)) * height,
  };
}

const GRID_STEPS = [30, 20, 10, 5, 2, 1, 0.5, 0.2, 0.1, 0.05, 0.02, 0.01, 0.005, 0.002, 0.001];

/** Round-number grid positions between two values, at least three where a step allows it. */
export function gridLines(from: number, to: number): number[] {
  const step = GRID_STEPS.find((s) => (to - from) / s >= 3) ?? GRID_STEPS[GRID_STEPS.length - 1];
  const lines: number[] = [];
  for (let i = Math.ceil(from / step - 1e-9); i * step <= to + 1e-9; i++) {
    lines.push(Number((i * step).toFixed(3)) + 0); // + 0 turns -0 into 0
  }
  return lines;
}

/** `51.5°N`, `0.13°W`. */
export function formatDegrees(value: number, axis: "lat" | "long"): string {
  const size = Number(Math.abs(value).toFixed(4));
  if (size === 0) return "0°";
  return `${size}°${axis === "lat" ? (value > 0 ? "N" : "S") : value > 0 ? "E" : "W"}`;
}

export interface GridPart {
  kind: "point" | "line" | "polygon";
  paths: LatLong[][];
}

export interface GridMark {
  key: string;
  label: string;
  parts: GridPart[];
}

export function pathData(paths: LatLong[][], closed: boolean, view: MapView, width: number, height: number) {
  return paths.map((path) => path.map((p, i) => {
    const { x, y } = project(p, view, width, height);
    return `${i ? "L" : "M"}${x} ${y}`;
  }).join("") + (closed ? "Z" : "")).join("");
}

// A page can have many geometry columns. Refuse an entire literal instead of drawing half a ring.
const PAGE_POINTS = 20_000;
const PAGE_LITERALS = 100;

function partsOf(shape: GeoShape, remaining: number) {
  const parts: GridPart[] = [];
  let count = 0;
  const point = ([long, lat]: Position) => {
    if (++count > remaining) throw new Error(`The map can show ${PAGE_POINTS} points per page.`);
    const p = position(lat, long);
    if (p === "invalid") throw new Error("Invalid longitude or latitude.");
    return p;
  };
  const line = (points: Position[]) => points.map(point);
  const polygon = (rings: Position[][]) => {
    parts.push({ kind: "polygon", paths: rings.map(line) });
  };
  const pending = [shape];
  while (pending.length) {
    const part = pending.pop()!;
    switch (part.type) {
      case "Point": parts.push({ kind: "point", paths: [[point(part.coordinates)]] }); break;
      case "MultiPoint": parts.push({ kind: "point", paths: [line(part.coordinates)] }); break;
      case "LineString": parts.push({ kind: "line", paths: [line(part.coordinates)] }); break;
      case "MultiLineString": parts.push({ kind: "line", paths: part.coordinates.map(line) }); break;
      case "Polygon": polygon(part.coordinates); break;
      case "MultiPolygon": part.coordinates.forEach(polygon); break;
      case "GeometryCollection":
        for (const child of part.geometries) pending.push(child);
        break;
    }
  }
  if (!count) throw new Error("Empty geometry.");
  return { count, parts };
}

const paintOrder = { polygon: 0, line: 1, point: 2 };

/** One selectable mark per result row, including all of its geometry variables. */
export function collectShapes(
  rows: readonly SparqlBinding[],
  offset: number,
  shape: (value: string, datatype: string) => GeoShape,
) {
  const marks: GridMark[] = [];
  const skipped: string[] = [];
  let remaining = PAGE_POINTS;
  let literals = 0;
  for (const [i, row] of rows.entries()) {
    const parts: GridPart[] = [];
    const names: string[] = [];
    const label = `Row ${offset + i + 1}`;
    for (const [name, term] of Object.entries(row)) {
      if (term.type !== "literal" || !term.datatype?.startsWith(GEO) || !term.datatype.endsWith("Literal")) continue;
      if (++literals > PAGE_LITERALS) continue;
      try {
        const geometry = partsOf(shape(term.value, term.datatype), remaining);
        remaining -= geometry.count;
        for (const part of geometry.parts) parts.push(part);
        names.push(`?${name}`);
      } catch (e) {
        skipped.push(`${label}, ?${name} — ${e instanceof Error ? e.message : String(e)}`);
      }
    }
    if (parts.length) {
      parts.sort((a, b) => paintOrder[a.kind] - paintOrder[b.kind]);
      marks.push({ key: String(i), label: `${label}, ${names.join(", ")}`, parts });
    }
  }
  if (literals > PAGE_LITERALS) {
    skipped.push(`${literals - PAGE_LITERALS} more geometries exceed the limit of ${PAGE_LITERALS} per page.`);
  }
  // Give small targets priority over a polygon beneath them.
  marks.sort((a, b) => paintOrder[a.parts[0].kind] - paintOrder[b.parts[0].kind]);
  return { marks, skipped };
}
