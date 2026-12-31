// The car hire demo's claim, solved by the real circuit that the page ships.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { Noir } from "@noir-lang/noir_js";

import { ageClaimInputs, isFalseClaim } from "../src/lib/age-claim.ts";

const json = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), "utf8"));
const circuit = json("../public/zk/filter_int_d2.json");
const encodings = json("../src/data/zk-age-operand-enc.generated.json");

/** The message of the error that stops the circuit, or null if it has a solution. */
async function refusal(inputs, used = circuit) {
  try {
    await new Noir(used).execute(inputs);
    return null;
  } catch (e) {
    return e.message;
  }
}

test("the claim has a solution from the age of 25", async () => {
  for (const age of [25, 30, 42]) {
    assert.equal(await refusal(ageClaimInputs(age, encodings[age])), null);
  }
});

test("a younger holder's claim is refused as false", async () => {
  const message = await refusal(ageClaimInputs(24, encodings[24]));
  assert.ok(message !== null && isFalseClaim(message), message);
});

test("any other failure is not taken for a false claim", async () => {
  const claim = ageClaimInputs(24, encodings[24]);
  const failures = {
    "stale encoding": [{ ...claim, operand_enc: encodings[30] }],
    "unknown comparison": [{ ...claim, op: "9" }],
    "digits that are none": [{ ...claim, digits: ["97", "52"] }],
    "missing input": [{ ...claim, bound: undefined }],
    "damaged circuit": [claim, { ...circuit, bytecode: circuit.bytecode.slice(0, 200) }],
  };
  for (const [name, [inputs, used]] of Object.entries(failures)) {
    const message = await refusal(inputs, used);
    assert.ok(message !== null, `${name} must stop the circuit`);
    assert.equal(isFalseClaim(message), false, `${name}: ${message}`);
  }
  for (const message of [
    "Assertion failed",
    "Circuit execution failed: Cannot satisfy constraint",
    "the claim is unsatisfiable",
    "signed filter verdict mismatch",
  ]) {
    assert.equal(isFalseClaim(message), false, message);
  }
});
