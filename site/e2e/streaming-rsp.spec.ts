// Streaming RSP on /capabilities: the bundle must close the right windows with the right contents
// as the scripted readings are pushed.
import type { Locator } from "@playwright/test";
import { expect, openDemo, readRows, requiresBundle, test } from "./support/surface-demo";

requiresBundle("rsp/sparq_rsp_wasm_bg.wasm");

/** Every fired window as [bounds, ...rows]. */
async function windows(demo: Locator): Promise<unknown[]> {
  const cards = await demo.getByTestId("rsp-window").all();
  return Promise.all(
    cards.map(async (card) => [
      await card.getByText(/^\[-?\d+, \d+\)$/).textContent(),
      ...(await readRows(card)),
    ]),
  );
}

const runStream = (demo: Locator) => demo.getByRole("button", { name: "Run stream" }).click();

test("a window fires when a reading passes its end, with the average of its readings", async ({
  page,
}) => {
  const demo = await openDemo(page, "streaming-rsp");
  const push = demo.getByRole("button", { name: "Push next reading" });
  await push.click();
  await push.click();
  await expect(demo.getByText("2 / 7 readings pushed · 0 windows fired")).toBeVisible();

  await push.click();
  await expect(demo.getByText("3 / 7 readings pushed · 1 window fired")).toBeVisible();
  expect(await windows(demo)).toEqual([["[0, 60)", ['"15.0"^^xsd:decimal']]]);

  await runStream(demo);
  await expect.poll(() => windows(demo)).toEqual([
    ["[0, 60)", ['"15.0"^^xsd:decimal']],
    ["[60, 120)", ['"25.0"^^xsd:decimal']],
    ["[120, 180)", ['"50.0"^^xsd:decimal']],
    ["[180, 240)", ['"60.0"^^xsd:decimal']],
  ]);
});

test("a narrower window regroups the same readings", async ({ page }) => {
  const demo = await openDemo(page, "streaming-rsp");
  await demo.locator("#rsp-range").fill("30");
  await demo.locator("#rsp-step").fill("30");
  await runStream(demo);
  await expect.poll(() => windows(demo)).toEqual([
    ["[0, 30)", ['"10.0"^^xsd:decimal']],
    ["[30, 60)", ['"20.0"^^xsd:decimal']],
    ["[60, 90)", ['"17.5"^^xsd:decimal']],
    ["[90, 120)", ['"40.0"^^xsd:decimal']],
    ["[120, 150)", ['"50.0"^^xsd:decimal']],
    ["[150, 180)", ['"0"^^xsd:integer']],
    ["[180, 210)", ['"60.0"^^xsd:decimal']],
  ]);
});

test("COUNT reports the readings of each window", async ({ page }) => {
  const demo = await openDemo(page, "streaming-rsp");
  await demo.getByRole("button", { name: "COUNT per window" }).click();
  await runStream(demo);
  await expect.poll(() => windows(demo)).toEqual([
    ["[0, 30)", ['"3"^^xsd:integer']],
    ["[30, 60)", ['"2"^^xsd:integer']],
    ["[60, 90)", ['"1"^^xsd:integer']],
  ]);
});

test("ISTREAM over a sliding window reports each subject only once", async ({ page }) => {
  const demo = await openDemo(page, "streaming-rsp");
  await demo.getByRole("button", { name: "ISTREAM sliding (new rows)" }).click();
  await runStream(demo);
  await expect.poll(() => windows(demo)).toEqual([
    ["[0, 40)", ["<http://ex/a>"], ["<http://ex/b>"]],
    ["[20, 60)", ["<http://ex/c>"]],
    ["[40, 80)", ["<http://ex/d>"]],
    ["[60, 100)"],
  ]);
});

test("a reading pushed after a flush opens a window that a second flush closes", async ({ page }) => {
  const demo = await openDemo(page, "streaming-rsp");
  const push = demo.getByRole("button", { name: "Push next reading" });
  const flush = demo.getByRole("button", { name: "Flush", exact: true });
  const flushed = demo.getByText(/^Stream flushed/);
  await push.click();
  await flush.click();
  await expect(flush).toBeDisabled();
  for (let reading = 2; reading <= 7; reading += 1) await push.click();
  await expect(demo.getByText(/^7 \/ 7 readings pushed/)).toBeVisible();
  // The last window is still open.
  await expect(flushed).toHaveCount(0);

  await flush.click();
  await expect(flushed).toBeVisible();
  expect((await windows(demo)).at(-1)).toEqual(["[180, 240)", ['"60.0"^^xsd:decimal']]);
});

test("the STEP slider names the kind of window it makes", async ({ page }) => {
  const demo = await openDemo(page, "streaming-rsp");
  await expect(demo.getByText("= RANGE ⇒ tumbling")).toBeVisible();
  await demo.locator("#rsp-step").fill("30");
  await expect(demo.getByText("< RANGE ⇒ sliding")).toBeVisible();
  await demo.locator("#rsp-step").fill("90");
  await expect(demo.getByText("> RANGE ⇒ gaps between windows")).toBeVisible();
});
