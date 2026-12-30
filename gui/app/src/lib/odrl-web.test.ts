import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import type { PolicyModule, SparqlResults, WasmModule } from "@sparq/client";
import { wasm } from "../../test-support/wasm.js";
import { SAMPLE_POLICY_TTL, type OdrlPreviewArgs } from "./odrl.js";
import { previewPolicy } from "./odrl-web.js";
import { appendRule, checkPolicy } from "./policy-check.js";

const [{ Store }, module] = await Promise.all([wasm<WasmModule>("core"), wasm<PolicyModule>("policy")]);
const fixture = JSON.parse(readFileSync(
  new URL("../../../fixtures/odrl-preview.json", import.meta.url), "utf8",
)) as {
  defaults: OdrlPreviewArgs;
  cases: { name: string; args: Partial<OdrlPreviewArgs>; expected?: unknown; error?: boolean }[];
};

function answers(json: string) {
  const result = JSON.parse(json) as SparqlResults;
  return result.boolean ?? result.results.bindings.map((row) => row.v.value);
}

for (const example of fixture.cases) {
  test(`preview parity — ${example.name}`, () => {
    const args = { ...fixture.defaults, ...example.args };
    if (example.error) {
      assert.throws(() => previewPolicy(Store, module, args));
      return;
    }
    const view = previewPolicy(Store, module, args);
    assert.equal(!!view.policy_error, !view.policy_ok);
    assert.deepEqual(view.panes.map((pane) => pane.requester), args.requesters);
    assert.deepEqual({
      ok: view.policy_ok,
      refused: view.refused,
      allow: view.panes.map((pane) => pane.allow),
      ungated: answers(view.ungated_json),
      gated: view.panes.map((pane) => answers(pane.results_json)),
    }, example.expected);
  });
}

test("an oversized dataset is refused before it is loaded", () => {
  const args = { ...fixture.defaults, dataset: " ".repeat((8 << 20) + 1) };
  assert.throws(() => previewPolicy(Store, module, args), /too large/);
});

test("a policy above the limits is not called malformed", () => {
  const { args } = fixture.cases.find((c) => c.name.startsWith("a policy above"))!;
  assert.throws(() => previewPolicy(Store, module, { ...fixture.defaults, ...args }), /Policy too large to preview/);
});

const ODRL = "http://www.w3.org/ns/odrl/2/";
const broad = `@prefix o: <${ODRL}> . <urn:p> o:permission [ o:action o:use ] .`;
test("comparison keeps both directions and incomplete answers", () => {
  const check = checkPolicy(module, broad, fixture.defaults.policy);
  assert.equal(check.comparison?.ab, "contains");
  assert.equal(check.comparison?.ba, "notContained");
  const blank = checkPolicy(module, broad, "");
  assert.equal(blank.comparison?.ab, "contains");
  assert.equal(blank.comparison?.ba, "notContained");
  const refused = broad.replace("o:permission", "o:conflict o:perm ; o:permission");
  const other = checkPolicy(module, refused, broad);
  assert.ok(other.refusal);
  assert.equal(other.comparison?.ab, "unknown");
  assert.equal(other.comparison?.ba, "unknown");
});

test("the two conflict ids refer to displayed rules even with a broken second editor", () => {
  const result = checkPolicy(module, SAMPLE_POLICY_TTL, "<");
  assert.ok(result.compareError);
  assert.equal(result.conflicts.length, 2);
  for (const conflict of result.conflicts) {
    assert.equal(conflict.overlap, "possible");
    for (const kind of ["permission", "prohibition"] as const) {
      assert.ok(result.rules.some((r) => r.kind === kind && r.id === conflict[kind]));
    }
  }
});

test("a policy that relates actions is marked, because the conflict check does not read that", () => {
  assert.equal(checkPolicy(module, broad, "").hierarchy, false);
  assert.equal(checkPolicy(module, `${broad} <urn:act> o:includedIn o:read .`, "").hierarchy, true);
});

test("adding a rule preserves the full source and works independently of prefixes", () => {
  const text = broad + " # leave me";
  const before = checkPolicy(module, text, "");
  const rule = { kind: "prohibition", action: ODRL + "read", target: "urn:asset", assignee: "urn:a" } as const;
  const next = appendRule(text, before.iri, rule);
  assert.ok(next.startsWith(text + "\n"));
  const after = checkPolicy(module, next, "");
  assert.equal(after.iri, before.iri);
  assert.equal(after.rules.length, 2);
  assert.equal(after.rules[1].assignee, "urn:a");
  assert.equal(checkPolicy(module, appendRule("", undefined, rule), "").rules.length, 1);
  for (const key of ["target", "action", "assignee"]) {
    assert.throws(() => appendRule(text, before.iri, { ...rule, [key]: "urn:x> . <urn:y" }), /IRI/);
  }
});
