// The HTTP server on /capabilities replays a recorded session, so it needs no wasm bundle. The
// subscription must show its frames in order, and the recorded bodies must agree with each other.
import type { Locator } from "@playwright/test";
import { expect, openDemo, test } from "./support/surface-demo";

interface Binding {
  s: { value: string };
  age: { value: string };
}

const people = (bindings: Binding[]) => bindings.map(({ s, age }) => [s.value, age.value]);

/** The JSON payload of a recorded server frame. */
async function payload(frame: Locator) {
  const wire = (await frame.locator("pre").textContent()) ?? "";
  return JSON.parse(wire.match(/^data: (.*)$/m)![1]);
}

test("the replay opens a stream, sends a snapshot, then only the rows an update adds", async ({
  page,
}) => {
  const demo = await openDemo(page, "http-server");
  const shown = demo.locator('[data-sse-frame][aria-hidden="false"]');
  await expect(demo.locator("[data-sse-frame]")).toHaveCount(5);
  await expect(shown).toHaveCount(0);

  await demo.getByRole("button", { name: "Play", exact: true }).click();
  await expect(demo.getByRole("button", { name: "Replay", exact: true })).toBeEnabled();
  await expect(shown).toHaveCount(5);
  expect(
    await shown.evaluateAll((frames) => frames.map((f) => f.getAttribute("data-sse-frame"))),
  ).toEqual(["client", "server", "server", "note", "server"]);

  expect(await payload(shown.nth(1))).toEqual({ subscribed: { alias: "ages", id: 1 } });
  const { notification: snapshot } = await payload(shown.nth(2));
  expect(snapshot.sequence).toBe(0);
  expect(people(snapshot.addedResults.results.bindings)).toEqual([
    ["http://ex/bob", "25"],
    ["http://ex/alice", "30"],
    ["http://ex/carol", "41"],
    ["http://ex/dave", "52"],
  ]);
  const { notification: diff } = await payload(shown.nth(4));
  expect(diff.sequence).toBe(1);
  expect(people(diff.addedResults.results.bindings)).toEqual([["http://ex/frank", "63"]]);
  expect(diff.removedResults.results.bindings).toEqual([]);

  await demo.getByRole("button", { name: "Reset", exact: true }).click();
  await expect(shown).toHaveCount(0);
});

test("the JSON and CSV recipes return the same rows", async ({ page }) => {
  const demo = await openDemo(page, "http-server");
  const response = async (id: string) =>
    (await demo.locator(`[data-recipe="${id}"] pre`).last().textContent()) ?? "";
  const expected = [
    ["http://ex/bob", "25"],
    ["http://ex/alice", "30"],
    ["http://ex/carol", "41"],
  ];
  expect(people(JSON.parse(await response("select")).results.bindings)).toEqual(expected);
  expect(await response("csv")).toBe(["s,age", ...expected.map((row) => row.join(","))].join("\n"));
  expect(JSON.parse(await response("ask"))).toEqual({ head: {}, boolean: true });
  expect(await response("update")).toMatch(/^HTTP\/1\.1 204 No Content\n/);
});
