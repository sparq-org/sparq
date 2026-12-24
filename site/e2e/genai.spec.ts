// Natural-language questions on /capabilities replay a recorded run, so they need no wasm bundle.
// The stages must appear one step at a time and end in that question's recorded rows.
import type { Locator } from "@playwright/test";
import { expect, expectRows, openDemo, test } from "./support/surface-demo";

const INTEGER = "^^<http://www.w3.org/2001/XMLSchema#integer>";
const RESOURCE = "http://wallscope.co.uk/resource/olympics";

const stages = (demo: Locator) =>
  demo
    .locator("[data-nlq-stage]")
    .evaluateAll((nodes) => nodes.map((node) => node.getAttribute("data-nlq-stage")));

async function step(demo: Locator, name: "Step" | "Next step"): Promise<void> {
  await demo.getByRole("button", { name, exact: true }).click();
}

test("a question is grounded, generated, validated and executed step by step", async ({ page }) => {
  const demo = await openDemo(page, "genai");
  await demo.getByRole("button", { name: "How many medals of each type were awarded?" }).click();
  await step(demo, "Step");
  expect(await stages(demo)).toEqual([]);
  await step(demo, "Next step");
  expect(await stages(demo)).toEqual(["generate"]);
  await step(demo, "Next step");
  expect(await stages(demo)).toEqual(["generate", "validate"]);
  await expect(demo.locator('[data-nlq-stage="validate"]')).toContainText("parsed OK");
  await step(demo, "Next step");
  expect(await stages(demo)).toEqual(["generate", "validate", "execute"]);
  await expectRows(demo.locator("[data-nlq-result]"), [
    ['"Gold"@en', `"13369"${INTEGER}`],
    ['"Bronze"@en', `"13293"${INTEGER}`],
    ['"Silver"@en', `"13106"${INTEGER}`],
  ]);

  await demo.getByRole("button", { name: "Reset", exact: true }).click();
  expect(await stages(demo)).toEqual([]);
});

test("the malformed first query is rejected, repaired and then executed", async ({ page }) => {
  const demo = await openDemo(page, "genai");
  await demo.getByRole("button", { name: /How many events does each sport have\?/ }).click();
  await step(demo, "Step");
  for (let i = 0; i < 4; i += 1) await step(demo, "Next step");
  expect(await stages(demo)).toEqual(["generate", "validate", "repair", "execute"]);

  const query = (stage: string) => demo.locator(`[data-nlq-stage="${stage}"] pre`);
  await expect(query("generate")).toContainText("(COUNT(?event) AS ?count\n");
  await expect(demo.locator('[data-nlq-stage="validate"]')).toContainText("parse error");
  await expect(query("repair")).toContainText("(COUNT(?event) AS ?count)\n");
  await expectRows(demo.locator("[data-nlq-result]"), [
    [`<${RESOURCE}/sport/Athletics>`, `"83"${INTEGER}`],
    [`<${RESOURCE}/sport/Shooting>`, `"83"${INTEGER}`],
    [`<${RESOURCE}/sport/Swimming>`, `"55"${INTEGER}`],
    [`<${RESOURCE}/sport/Cycling>`, `"44"${INTEGER}`],
    [`<${RESOURCE}/sport/Sailing>`, `"38"${INTEGER}`],
  ]);
  await expect(demo.getByText("Showing the first 5 of 66 rows")).toBeVisible();
});

test("a yes/no question ends in a boolean", async ({ page }) => {
  const demo = await openDemo(page, "genai");
  await demo.getByRole("button", { name: "Are there any athletes taller than 200" }).click();
  await step(demo, "Step");
  for (let i = 0; i < 3; i += 1) await step(demo, "Next step");
  await expect(demo.locator("[data-nlq-result]")).toContainText("ASK → true");
});
