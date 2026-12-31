// Unit tests for how Browse unfolds blank nodes (#2701).
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import type { SparqlBinding, SparqlTerm } from "@sparq/client";
import { groupBlankStatements, unfoldTerms, unreadBlankNodes, type UnfoldedTerm } from "./blank-nodes.js";

const b = (value: string): SparqlTerm => ({ type: "bnode", value });
const lit = (value: string): SparqlTerm => ({ type: "literal", value });
const row = (s: string, p: string, o: SparqlTerm): SparqlBinding => ({
  s: { type: "bnode", value: s },
  p: { type: "uri", value: p },
  o,
});

/** `[p: value, …]` for an unfolded blank node, `^` for a repeated one, `…` omitted, `?` unread. */
function draw({ term, statements, folded }: UnfoldedTerm): string {
  if (statements) return `[${statements.map(({ p, value }) => `${p}: ${draw(value)}`).join(", ")}]`;
  return folded === "repeated" ? "^" : folded === "omitted" ? "…" : folded === "unread" ? "?" : String(term.value);
}
/** Every node was looked up. */
const ALL = { has: () => true } as unknown as ReadonlySet<string>;
const count = (value: UnfoldedTerm): number =>
  (value.statements ?? []).reduce((n, s) => n + 1 + count(s.value), 0);

test("a statement read at two depths is shown once", () => {
  const blanks = groupBlankStatements([
    row("x", "name", lit("n")),
    row("y", "r", b("x")),
    row("x", "name", lit("n")),
    row("x", "name", { type: "literal", value: "n", "xml:lang": "en" }),
  ]);
  assert.equal(draw(unfoldTerms([b("x")], blanks, ALL).values[0]), "[name: n, name: n]");
  assert.deepEqual(unreadBlankNodes([row("y", "r", b("x")), row("y", "r", b("z"))], new Set(["x"])), ["z"]);
});

test("each value unfolds a blank node once, then points back to it", () => {
  const blanks = groupBlankStatements([
    row("x", "self", b("x")),
    row("x", "to", b("y")),
    row("y", "back", b("x")),
    row("y", "unknown", b("z")),
  ]);
  const { values, truncated } = unfoldTerms([b("x"), b("y"), lit("plain")], blanks, new Set(["x", "y"]));
  assert.deepEqual(values.map(draw), [
    "[self: ^, to: [back: ^, unknown: ?]]",
    "[back: [self: ^, to: ^], unknown: ?]",
    "plain",
  ]);
  assert.equal(truncated, false);
});

test("a node without statements is told from one that was not looked up", () => {
  const blanks = groupBlankStatements([row("x", "to", b("empty")), row("x", "to", b("elsewhere"))]);
  const { values } = unfoldTerms([b("x")], blanks, new Set(["x", "empty"]));
  assert.equal(draw(values[0]), "[to: empty, to: ?]");
});

test("ten nodes that all refer to each other unfold in full, each once per value", () => {
  const names = Array.from({ length: 10 }, (_, i) => `n${i}`);
  const blanks = groupBlankStatements(
    names.flatMap((s) => names.filter((o) => o !== s).map((o) => row(s, "knows", b(o)))),
  );
  const { values, truncated } = unfoldTerms(names.map(b), blanks, ALL);
  assert.deepEqual(values.map(count), names.map(() => 90));
  assert.equal(truncated, false);
});

test("a page stops at its limit and says so", () => {
  const blanks = groupBlankStatements([
    row("x", "p", lit("1")),
    row("x", "p", lit("2")),
    row("y", "p", lit("3")),
  ]);
  assert.deepEqual(unfoldTerms([b("x"), b("y")], blanks, ALL, 3).truncated, false);
  const cut = unfoldTerms([b("x"), b("y"), b("x")], blanks, ALL, 1);
  assert.deepEqual(cut.values.map(draw), ["[p: 1]", "…", "…"]);
  assert.equal(cut.truncated, true);
});

test("a long chain is cut, unless its far end is also a nearer value", () => {
  const chain = Array.from({ length: 14 }, (_, i) => row(`n${i}`, "next", b(`n${i + 1}`)));
  const { values, truncated } = unfoldTerms([b("n0")], groupBlankStatements(chain), ALL);
  assert.equal(count(values[0]), 10);
  assert.equal(truncated, true);

  const near = [...chain.slice(0, 11), row("n0", "other", b("n10"))];
  assert.equal(unfoldTerms([b("n0")], groupBlankStatements(near), ALL).truncated, false);
});

test("a change of tag case does not repeat a statement, but direction matters", () => {
  const tagged = { type: "literal" as const, value: "x", "xml:lang": "en" };
  const blanks = groupBlankStatements([
    row("b", "p", tagged),
    row("b", "p", { ...tagged, "xml:lang": "EN" }),
    row("b", "p", { ...tagged, "its:dir": "ltr" }),
  ]);
  assert.equal(blanks.get("b")?.length, 2);
});
