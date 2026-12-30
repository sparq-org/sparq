// Checks that the MCP for Solid specification, its published tool contract and the tools of
// the sparq-mcp crate stay consistent. Run via `npm run test:unit`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const spec = read("../specs/mcp-solid.typ");
const contract = JSON.parse(read("../public/ns/mcp-solid/tools.json"));
const crate = read("../../crates/sparq-mcp/src/solid.rs");

const requirements = [...spec.matchAll(/^#req\("([A-Z]+-\d+)", "([^"]+)"\)\[\n([\s\S]*?)\n\]/gm)].map(
  ([, id, standing, body]) => ({ id, standing, body }),
);

test("mcp-solid: every requirement has a unique id, a known standing and a normative keyword", () => {
  assert.equal(requirements.length, spec.match(/^#req\(/gm).length, "every #req call must parse");
  assert.equal(new Set(requirements.map((r) => r.id)).size, requirements.length, "ids are unique");
  for (const { id, standing, body } of requirements) {
    assert.ok(["Partial", "Proposal"].includes(standing), `${id}: ${standing}`);
    assert.match(body, /#strong\[(MUST|SHOULD|MAY)/, `${id} must state a requirement`);
  }
});

test("mcp-solid: normative keywords appear only inside requirements", () => {
  let rest = spec.slice(spec.indexOf("== Classes <sec-classes>"));
  for (const { body } of requirements) rest = rest.replace(body, "");
  assert.doesNotMatch(rest, /\b(MUST|SHOULD|MAY)\b/);
});

test("mcp-solid: every requirement that the text or the crate cites exists", () => {
  const ids = new Set(requirements.map((r) => r.id));
  const groups = [...new Set(requirements.map((r) => r.id.split("-")[0]))].join("|");
  for (const [name, source] of Object.entries({ spec, crate })) {
    const cited = [...source.matchAll(new RegExp(`\\b(?:${groups})-\\d+\\b`, "g"))].map((m) => m[0]);
    assert.ok(cited.length > 0, `${name} cites requirements`);
    for (const id of cited) assert.ok(ids.has(id), `${name} cites the unknown requirement ${id}`);
  }
});

test("mcp-solid: the status section lists only requirements marked Proposal", () => {
  const status = spec.slice(spec.indexOf("= Implementation status"), spec.indexOf("\n= References"));
  const listed = [...status.matchAll(/\b[A-Z]+-\d+\b/g)].map((m) => m[0]);
  assert.ok(listed.length > 0, "the status section lists requirements");
  for (const id of listed) {
    assert.equal(requirements.find((r) => r.id === id)?.standing, "Proposal", id);
  }
});

test("mcp-solid: the contract is well formed and the specification renders every tool", () => {
  for (const { class: cls, definition } of contract.tools) {
    const { name, inputSchema, outputSchema, annotations } = definition;
    assert.match(name, /^[A-Za-z0-9_.-]{1,128}$/);
    assert.ok(spec.includes(`#tool-table("${name}")`), `${name} is rendered`);
    for (const schema of [inputSchema, outputSchema]) {
      assert.equal(schema.type, "object");
      for (const member of schema.required) assert.ok(member in schema.properties, `${name}.${member}`);
    }
    assert.equal(annotations.readOnlyHint, ["Read", "Query"].includes(cls), `${name}: readOnlyHint`);
  }
});

test("mcp-solid: the crate advertises each tool with the input names of the contract", () => {
  // Contract inputs that the crate does not have.
  const missing = { container_list: ["cursor"], resource_put: ["content_base64", "if_match"], resource_delete: ["if_match"] };
  for (const { definition } of contract.tools) {
    const declared = crate.split("pub const ").find((c) => c.includes(`name: "${definition.name}"`));
    assert.ok(declared, `the crate declares ${definition.name}`);
    const inputs = [...declared.split('"required"')[0].matchAll(/"(\w+)": \{\s*"type"/g)].map((m) => m[1]);
    const expected = Object.keys(definition.inputSchema.properties).filter(
      (p) => !(missing[definition.name] ?? []).includes(p),
    );
    assert.deepEqual(inputs.sort(), expected.sort(), definition.name);
  }
});
