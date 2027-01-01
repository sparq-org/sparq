// The captured car-hire presentation (public/zk/car-hire-*.json), which
// `crates/sparq-zk-compose/examples/site_car_hire_capture.rs` writes: the page can read it,
// and every proof in it verifies with the same library as in the browser.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Barretenberg, UltraHonkVerifierBackend } from "@aztec/bb.js";

import { COMPOSITION_MEMBERS } from "../src/data/zk-car-hire.ts";
import { verifyCapturedProofs } from "../src/lib/zk-captured.ts";

const read = (path) => JSON.parse(readFileSync(new URL(`../${path}`, import.meta.url), "utf8"));
const manifest = read("public/zk/car-hire-manifest.json");
const keys = read("public/zk/car-hire-keys.json");

let api;
before(async () => {
  api = await Barretenberg.new({ threads: 1 });
});
after(() => api.destroy());

test("the file has the shape that the native crate writes", () => {
  assert.deepEqual(Object.keys(manifest).sort(), ["capturedAt", "note", "subProofs", "type"]);
  for (const proof of manifest.subProofs) {
    assert.deepEqual(Object.keys(proof).sort(), ["member", "proof", "publicInputs", "relation"]);
    assert.ok(proof.proof.every((b) => Number.isInteger(b) && b >= 0 && b <= 255));
    assert.ok(proof.publicInputs.every((h) => /^0x[0-9a-f]{64}$/.test(h)));
  }
});

test("the page lists the captured proofs in their order", () => {
  assert.deepEqual(
    COMPOSITION_MEMBERS.map((m) => m.snapshot),
    manifest.subProofs.map((p) => p.member),
  );
});

test("every captured proof verifies", async () => {
  const progress = [];
  const results = await verifyCapturedProofs(
    manifest,
    keys,
    new UltraHonkVerifierBackend(api),
    (soFar) => progress.push(soFar.length),
  );
  assert.deepEqual(results, manifest.subProofs.map(() => true));
  assert.deepEqual(progress, manifest.subProofs.map((_, i) => i + 1));
});

test("a changed proof or public input fails, and the others still count", async () => {
  const changed = structuredClone(manifest);
  changed.subProofs[1].proof[5000] ^= 1;
  const inputs = changed.subProofs[4].publicInputs;
  inputs[3] = inputs[3].replace(/19$/, "1a"); // the age limit, 25 to 26
  assert.notDeepEqual(inputs, manifest.subProofs[4].publicInputs);

  const results = await verifyCapturedProofs(changed, keys, new UltraHonkVerifierBackend(api));
  assert.deepEqual(results, manifest.subProofs.map((_, i) => i !== 1 && i !== 4));
});

test("a missing key or an empty presentation is an error, never a pass", async () => {
  const verifier = { verifyProof: async () => true };
  await assert.rejects(verifyCapturedProofs(manifest, {}, verifier), /no verification key/);
  await assert.rejects(
    verifyCapturedProofs({ ...manifest, subProofs: [] }, keys, verifier),
    /has no proofs/,
  );
});

test("the captured age proof is about the encoding that the page ships for its age", () => {
  const ages = read("src/data/zk-age-operand-enc.generated.json");
  const age = readFileSync(new URL("../src/data/zk-car-hire.ts", import.meta.url), "utf8").match(
    /ex:age\s+"(\d+)"/,
  )[1];
  // The circuit's public inputs in order: challenge, operand_enc, op, bound, expected.
  const ageProof = manifest.subProofs.find((p) => p.member === "filter_int_d2");
  assert.equal(ageProof.publicInputs[1], ages[age]);
});
