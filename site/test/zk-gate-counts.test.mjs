// The pages about the ZK circuits: every circuit they name has a gate count, and every
// caveat of the SPARQL catalog reaches the reader. That the counts are right is a test of
// sparq-zk-compose (bench/zk-compose/scripts/gate_files.py --check).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import {
  CIRCUIT_FAMILY,
  CIRCUIT_FAMILY_EXPLAINER,
  COMPOSITION_MEMBERS,
} from "../src/data/zk-car-hire.ts";
import { normFlag, normStatus } from "../src/data/zk-sparql-catalog.ts";

const json = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));

test("the car hire page names only circuits with a gate count", () => {
  const counted = new Set(
    json("../src/data/zk-circuit-costs.json").members.map((m) => m.member),
  );
  const named = [
    ...CIRCUIT_FAMILY.map((c) => c.name),
    ...CIRCUIT_FAMILY_EXPLAINER.map((c) => c.representative),
    ...COMPOSITION_MEMBERS.map((c) => c.snapshot),
  ];
  assert.ok(named.length > 0);
  assert.deepEqual(named.filter((name) => !counted.has(name)), []);
});

test("every status and flag of the SPARQL catalog is known to the page", () => {
  const queries = Object.values(json("../src/data/zk-sparql-catalog.generated.json").queries);
  for (const q of queries) {
    assert.ok(normStatus(q.status));
    assert.equal(normFlag(q.flag), q.flag);
  }
  assert.ok(queries.some((q) => q.flag === "BOUNDED_DEPTH_EXISTENCE_ONLY"));
});

test("an unknown status or flag is refused instead of hidden", () => {
  assert.throws(() => normFlag("SOMETHING_NEW"), /unknown flag/);
  assert.throws(() => normStatus("something new"), /unknown status/);
});
