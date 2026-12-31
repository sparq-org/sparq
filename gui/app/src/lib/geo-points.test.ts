// Unit tests for the Browse map's position reading and projection (#2701).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import type { SparqlBinding } from "@sparq/client";
import {
  collectPlaces,
  collectShapes,
  pathData,
  fitView,
  formatDegrees,
  gridLines,
  parseWktPoint,
  project,
  WORLD_VIEW,
} from "./geo-points.js";

test("parseWktPoint: longitude first by default, latitude first for EPSG:4326", () => {
  const london = { lat: 51.5, long: -0.12 };
  assert.deepEqual(parseWktPoint("POINT(-0.12 51.5)"), london);
  assert.deepEqual(parseWktPoint(" point Z ( -1.2e-1  51.5 12 ) "), london);
  assert.deepEqual(parseWktPoint("<http://www.opengis.net/def/crs/OGC/1.3/CRS84> POINT(-0.12 51.5)"), london);
  assert.deepEqual(parseWktPoint("<http://www.opengis.net/def/crs/EPSG/0/4326> POINT(51.5 -0.12)"), london);
});

test("parseWktPoint: says why a value is not drawn", () => {
  assert.equal(parseWktPoint("POLYGON((0 0, 1 0, 1 1, 0 0))"), "shape");
  assert.equal(parseWktPoint("POINT EMPTY"), "shape");
  assert.equal(parseWktPoint("<http://www.opengis.net/def/crs/EPSG/0/27700> POINT(530000 180000)"), "crs");
  assert.equal(parseWktPoint("POINT(200 10)"), "invalid");
  assert.equal(parseWktPoint("POINT(10)"), "invalid");
  assert.equal(parseWktPoint("POINT(1 2) }"), "invalid");
});

test("positions are read in one pass, however long the text is", () => {
  const digits = "1".repeat(200_000);
  const spaces = " ".repeat(200_000);
  const started = performance.now();
  assert.equal(parseWktPoint(`POINT(${digits}x`), "invalid");
  assert.equal(parseWktPoint(`${spaces}x`), "shape");
  assert.equal(parseWktPoint(`POINT${spaces}x`), "shape");
  assert.equal(parseWktPoint(`LINESTRING(${digits} 1`), "shape");
  assert.deepEqual(collectPlaces([wgs("a", `${digits}x`, "5")]).skipped.invalid, 1);
  assert.deepEqual(parseWktPoint(`${spaces}POINT(2 1)${spaces}`), { lat: 1, long: 2 });
  // A generous limit for reading each text once.
  assert.ok(performance.now() - started < 2_000);
});

const uri = (value: string) => ({ type: "uri" as const, value });
const lit = (value: string) => ({ type: "literal" as const, value });
const wgs = (s: string, lat: string, long: string): SparqlBinding => ({ s: uri(s), lat: lat ? lit(lat) : uri("x"), long: lit(long) });

test("collectPlaces: groups resources by place, once each, and counts what it skips", () => {
  const { places, skipped } = collectPlaces([
    wgs("a", "10", "20"),
    wgs("b", "10.0", "20"),
    { s: uri("a"), wkt: lit("POINT(20 10)") },
    wgs("c", "40", "-5"),
    wgs("d", "north", "5"),
    wgs("e", "", "5"),
    { s: uri("f"), wkt: lit("LINESTRING(0 0, 1 1)") },
    { ...wgs("g", "1", "2"), lats: lit("2"), longs: lit("1") },
    { ...wgs("h", "1", "2"), lats: lit("1"), longs: lit("3") },
  ]);
  assert.deepEqual(places.map((p) => [p.lat, p.long, p.resources.map((r) => r.value)]), [
    [40, -5, ["c"]],
    [10, 20, ["a", "b"]],
  ]);
  assert.deepEqual(skipped, { shape: 1, crs: 0, invalid: 2, ambiguous: 2 });
});

test("fitView: holds every place with a margin and never leaves the world", () => {
  const cases = [
    [{ lat: 51.5, long: -0.12 }],
    [{ lat: 51.5, long: -0.12 }, { lat: 48.85, long: 2.35 }],
    [{ lat: 89.99, long: 179.99 }],
    [{ lat: -80, long: -170 }, { lat: 80, long: 170 }],
  ];
  for (const places of cases) {
    const view = fitView(places, 2);
    assert.ok(view.west >= -180 && view.east <= 180 && view.south >= -90 && view.north <= 90, JSON.stringify(view));
    for (const place of places) {
      const { x, y } = project(place, view, 640, 320);
      assert.ok(x >= 0 && x <= 640 && y >= 0 && y <= 320, JSON.stringify({ place, view }));
    }
  }
  assert.deepEqual(fitView([], 2), WORLD_VIEW);
});

test("project: north is up and east is right", () => {
  assert.deepEqual(project({ lat: 90, long: -180 }, WORLD_VIEW, 640, 320), { x: 0, y: 0 });
  assert.deepEqual(project({ lat: 0, long: 0 }, WORLD_VIEW, 640, 320), { x: 320, y: 160 });
});

test("gridLines and formatDegrees: round numbers with a hemisphere", () => {
  assert.deepEqual(gridLines(-90, 90), [-90, -60, -30, 0, 30, 60, 90]);
  assert.deepEqual(gridLines(0.05, 0.45), [0.1, 0.2, 0.3, 0.4]);
  assert.equal(formatDegrees(-0.125, "long"), "0.125°W");
  assert.equal(formatDegrees(51.5, "lat"), "51.5°N");
  assert.equal(formatDegrees(0, "lat"), "0°");
});

const literal = (value: string) => ({
  type: "literal" as const, value, datatype: "http://www.opengis.net/ont/geosparql#wktLiteral",
});

test("the grid groups a row's literals, draws polygon holes and fits every vertex", () => {
  const rows: SparqlBinding[] = [
    { p: literal("point"), label: { type: "literal", value: "untyped" } },
    { area: literal("polygon"), route: literal("line") },
    { name: { type: "uri", value: "urn:1" } },
  ];
  const { marks, skipped } = collectShapes(rows, 25, (value, datatype) => {
    assert.equal(datatype, literal("").datatype);
    if (value === "point") return { type: "Point", coordinates: [12, 5] };
    if (value === "line") return { type: "LineString", coordinates: [[0, 0], [1, 2]] };
    assert.equal(value, "polygon");
    return {
      type: "Polygon",
      coordinates: [
        [[0, 0], [10, 0], [0, 10], [0, 0]],
        [[1, 1], [1, 2], [2, 1], [1, 1]],
      ],
    };
  });
  assert.deepEqual(skipped, []);
  assert.deepEqual(marks.map(({ key, label }) => [key, label]), [
    ["1", "Row 27, ?area, ?route"], ["0", "Row 26, ?p"],
  ]);
  assert.deepEqual(marks[1].parts[0].paths, [[{ long: 12, lat: 5 }]]);
  const [polygon, line] = marks[0].parts;
  assert.equal(pathData(polygon.paths, true, WORLD_VIEW, 360, 180),
    "M180 90L190 90L180 80L180 90ZM181 89L181 88L182 89L181 89Z");
  assert.equal(pathData(line.paths, false, WORLD_VIEW, 360, 180), "M180 90L181 88");
  const view = fitView(marks.flatMap((m) => m.parts.flatMap(({ paths }) => paths.flat())), 2);
  assert.ok(view.east >= 12 && view.north >= 10 && view.south <= 0 && view.west <= 0);
});

test("collections draw each member and a rejected literal names its row and column", () => {
  const { marks, skipped } = collectShapes(
    [{ a: literal("collection"), b: literal("crs") }, { c: literal("empty") }, { d: literal("bad") }],
    0,
    (v) => {
      if (v === "crs") throw new Error("Unknown CRS");
      if (v === "empty") return { type: "GeometryCollection", geometries: [] };
      if (v === "bad") return { type: "Point", coordinates: [NaN, 0] };
      return {
        type: "GeometryCollection",
        geometries: [
          { type: "MultiPoint", coordinates: [[0, 0], [1, 1]] },
          { type: "MultiLineString", coordinates: [[[2, 2], [3, 4]]] },
          { type: "GeometryCollection", geometries: [
            { type: "MultiPolygon", coordinates: [[[[0, 0], [1, 0], [0, 1], [0, 0]]]] },
          ] },
        ],
      };
    },
  );
  assert.deepEqual(marks[0].parts.map((p) => p.kind), ["polygon", "line", "point"]);
  assert.deepEqual(skipped, [
    "Row 1, ?b — Unknown CRS", "Row 2, ?c — Empty geometry.", "Row 3, ?d — Invalid longitude or latitude.",
  ]);
});

test("a whole geometry is omitted at the page budget and wide results limit wasm calls", () => {
  const { marks, skipped } = collectShapes(
    [{ a: literal("a"), b: literal("b"), c: literal("c") }], 0,
    () => ({ type: "MultiPoint", coordinates: Array(10000).fill([0, 0]) }),
  );
  assert.equal(marks[0].parts.length, 2);
  assert.match(skipped[0], /Row 1, \?c.*points per page/);
  let calls = 0;
  const wide = Object.fromEntries(Array.from({ length: 105 }, (_, i) => [String(i), literal("a")]));
  const result = collectShapes([wide], 0, () => {
    calls++;
    return { type: "Point", coordinates: [0, 0] };
  });
  assert.equal(calls, 100);
  assert.match(result.skipped[0], /^5 more geometries/);
  assert.equal(fitView(Array(300000).fill({ lat: 0, long: 1 }), 2).north, 0.01);
});

test("a resource at the same point is listed once regardless of JSON field order", () => {
  const { places } = collectPlaces([
    wgs("urn:s", "1", "2"),
    { s: { value: "urn:s", type: "uri" }, wkt: lit("POINT(2 1)") },
  ]);
  assert.deepEqual(places[0].resources, [uri("urn:s")]);
});

test("a declared WKT dimension must match the coordinates", () => {
  for (const text of ["POINT Z (1 2)", "POINT M (1 2 3 4)", "POINT ZM (1 2 3)"]) {
    assert.equal(parseWktPoint(text), "invalid", text);
  }
  assert.deepEqual(parseWktPoint("POINT ZM (1 2 3 4)"), { lat: 2, long: 1 });
});

test("a different CRS with a familiar suffix does not determine axis order", () => {
  for (const suffix of ["EPSG/0/4326", "OGC/1.3/CRS84"]) {
    assert.equal(parseWktPoint(`<https://example.org/${suffix}> POINT(10 20)`), "crs");
  }
  assert.deepEqual(parseWktPoint("<https://www.opengis.net/def/crs/EPSG/9.9.1/4326> POINT(10 20)"), { lat: 10, long: 20 });
});
