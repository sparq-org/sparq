// (#2701) Points for the Browse map: which statements carry a position, how a WKT point literal
// is read, and the flat longitude/latitude projection the panel draws. Pure and DOM-free.

import type { SparqlBinding, SparqlTerm } from "@sparq/client";

import { resourcePattern, type Selection } from "./browse-query.js";
import { iriToken, triplePattern, valuesClause } from "./explore-query.js";

const WGS84 = "http://www.w3.org/2003/01/geo/wgs84_pos#";
const GEO = "http://www.opengis.net/ont/geosparql#";

/**
 * Positions of the selected resources: `?lat`/`?long` from WGS84 vocabulary, or `?wkt` from a
 * `geo:wktLiteral` held directly or by the resource's geometry node.
 */
export function positionsQuery(
  { scope, filters, matches }: Selection,
  limit: number,
): string {
  const triple = triplePattern(scope);
  const wkt = `FILTER(DATATYPE(?wkt) = ${iriToken(`${GEO}wktLiteral`)})`;
  const base = filters.length === 0 ? "" : `${resourcePattern(triple, filters, matches)}\n  `;
  return `SELECT DISTINCT ?s ?lat ?long ?wkt WHERE {
  ${base}{ ${triple("?s", iriToken(`${WGS84}lat`), "?lat")} ${triple("?s", iriToken(`${WGS84}long`), "?long")} }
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
export type SkipReason = "shape" | "crs" | "invalid";

const NUMBER = String.raw`[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?`;
const POINT = new RegExp(
  String.raw`^\s*(?:<([^<>]*)>)?\s*POINT\s*(?:(?:ZM|Z|M)\b)?\s*\(\s*(${NUMBER})\s+(${NUMBER})(?:\s+${NUMBER}){0,2}\s*\)\s*$`,
  "i",
);
const CRS84 = /\/OGC\/[^/]*\/CRS84$/i;
const EPSG_4326 = /\/EPSG\/[^/]*\/4326$/i;

function position(lat: number, long: number): LatLong | "invalid" {
  const ok = Math.abs(lat) <= 90 && Math.abs(long) <= 180;
  return ok ? { lat, long } : "invalid";
}

/**
 * A `geo:wktLiteral` point. Without a CRS, GeoSPARQL means CRS84 (longitude first); an explicit
 * EPSG:4326 is latitude first. Any other CRS is refused rather than drawn in the wrong place.
 */
export function parseWktPoint(lexical: string): LatLong | SkipReason {
  const m = POINT.exec(lexical);
  if (!m) return /^\s*(?:<[^<>]*>)?\s*POINT\s*(?:(?:ZM|Z|M)\b)?\s*\(/i.test(lexical) ? "invalid" : "shape";
  const [first, second] = [Number(m[2]), Number(m[3])];
  if (m[1] === undefined || CRS84.test(m[1])) return position(second, first);
  if (EPSG_4326.test(m[1])) return position(first, second);
  return "crs";
}

const COORDINATE = new RegExp(`^${NUMBER}$`);

function coordinate(term: SparqlTerm | undefined): number {
  const text = term?.type === "literal" ? term.value.trim() : "";
  return COORDINATE.test(text) ? Number(text) : Number.NaN;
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
  const skipped: PlaceSet["skipped"] = { shape: 0, crs: 0, invalid: 0 };
  for (const row of rows) {
    const resource = row["s"];
    if (!resource) continue;
    const wkt = row["wkt"];
    const point =
      wkt?.type === "literal"
        ? parseWktPoint(wkt.value)
        : position(coordinate(row["lat"]), coordinate(row["long"]));
    if (typeof point === "string") {
      skipped[point]++;
      continue;
    }
    const key = `${point.lat},${point.long}`;
    const id = `${key} ${JSON.stringify(resource)}`;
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
  const lats = places.map((p) => p.lat);
  const longs = places.map((p) => p.long);
  const midLat = (Math.min(...lats) + Math.max(...lats)) / 2;
  const midLong = (Math.min(...longs) + Math.max(...longs)) / 2;
  let height = Math.max((Math.max(...lats) - Math.min(...lats)) * 1.25, MIN_SPAN);
  let width = Math.max((Math.max(...longs) - Math.min(...longs)) * 1.25, MIN_SPAN);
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
