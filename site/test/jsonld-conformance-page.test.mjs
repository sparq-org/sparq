import { test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import { jsonLdConformanceLanes, jsonLdEarlReport } from "../src/data/jsonld-conformance.ts";

const root = new URL("../", import.meta.url);
const pageUrl = new URL("src/app/assurance/jsonld-conformance/page.tsx", root);

test("JSON-LD scoreboard shows every processor API lane", async () => {
  const page = await readFile(pageUrl, "utf8");
  assert.deepEqual(
    jsonLdConformanceLanes.map(({ id, floor, total }) => [id, floor, total]),
    [
      ["toRdf", 460, 467],
      ["expand", 381, 385],
      ["flatten", 55, 58],
      ["compact", 244, 246],
      ["frame", 92, 92],
      ["fromRdf", 52, 53],
      ["html", 49, 50],
      ["remote-doc", 18, 18],
    ],
  );
  assert.deepEqual(jsonLdEarlReport, {
    passed: 1295, failed: 1, total: 1296, toRdfPassed: 448, toRdfTotal: 448,
  });
  assert.equal(jsonLdConformanceLanes[0].label, "JSON-LD to RDF");
  assert.match(page, /jsonLdConformanceLanes\.map/);
  assert.match(page, /\{lane\.label\}/);
  assert.match(page, /\{lane\.component\}/);
  assert.match(page, /\{lane\.floor\}\/\{lane\.total\}/);
});

test("page attributes EARL to the processor and says how stores load JSON-LD", async () => {
  const page = await readFile(pageUrl, "utf8");
  assert.match(page, /EARL report measures the <strong>sparq-jsonld processor API<\/strong>/);
  assert.match(page, /\{jsonLdEarlReport\.passed\}\/\{jsonLdEarlReport\.total\}/);
  assert.match(page, /\{jsonLdEarlReport\.toRdfPassed\}\/\{jsonLdEarlReport\.toRdfTotal\}/);
  assert.match(page, /loading a <strong>sparq-core Graph<\/strong> must match the processor&apos;s\s+dataset or error code with the same base IRI, default options and no remote contexts/);
  assert.match(page, /Measured floors, not conformance claims/);
  assert.match(page, /A lane below its total is not claimed conformant/);
  assert.match(page, /EARL omits 1\.0-only entries/);
});

test("site snapshots match every lib-side pass floor", async () => {
  const modules = {
    toRdf: "to_rdf", expand: "expand",
    flatten: "flatten", compact: "compact", frame: "frame", fromRdf: "from_rdf",
    html: "html", "remote-doc": "remote_doc",
  };
  await Promise.all(jsonLdConformanceLanes.map(async (lane) => {
    const source = await readFile(new URL(`../crates/sparq-conformance/src/floors/${modules[lane.id]}.rs`, root), "utf8");
    const floor = source.match(/^pub const FLOOR: usize = (\d+);/m);
    assert.ok(floor, `missing ${lane.id} floor`);
    assert.equal(lane.floor, Number(floor[1]), `${lane.id} site floor drifted`);
  }));
});
