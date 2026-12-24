// /showcase/solid-pairs: one query over one Pod must return exactly the graphs each pair may read.
// react-compiler-regressions.spec.ts covers when a selector re-runs an edited query.
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support";
import { expect, readRows, requiresBundle, test } from "./support/surface-demo";

requiresBundle("sparq_wasm_bg.wasm");

const result = (page: Page, pair: "A" | "B") => page.locator(`[data-solid-pair="${pair}"]`);
const run = (page: Page) => page.getByRole("button", { name: /^Run .* for both pairs$/ }).click();

/** Rows per named graph, in the order the query returned them. */
async function graphs(page: Page, pair: "A" | "B"): Promise<Record<string, number>> {
  const counts: Record<string, number> = {};
  for (const [graph] of await readRows(result(page, pair))) counts[graph] = (counts[graph] ?? 0) + 1;
  return counts;
}

async function pick(page: Page, pair: "A" | "B", session: string): Promise<void> {
  await page
    .getByRole("group", { name: `Pair ${pair}`, exact: true })
    .locator(`input[value="${session}"]`)
    .check();
}

const PROFILE = { "<…/profile/card>": 3 };
const CALENDAR = { "<…/calendar/shared>": 4 };
const HEALTH = { "<…/health/records>": 4 };
const NOTES = { "<…/notes/private>": 2 };

test.beforeEach(async ({ page }) => {
  await gotoAppReady(page, "showcase/solid-pairs/");
});

test("the same query returns different graphs to the owner and to a stranger", async ({ page }) => {
  await run(page);
  await expect.poll(() => graphs(page, "A")).toEqual({ ...CALENDAR, ...NOTES, ...PROFILE });
  expect(await readRows(result(page, "B"))).toEqual([
    ["homepage", "<https://alice.example/>"],
    ["name", '"Alice Okafor"'],
    ["title", '"Hydrologist"'],
  ].map(([property, value]) => [
    "<…/profile/card>",
    "<…/profile/card#me>",
    `<foaf:${property}>`,
    value,
  ]));
  await expect(result(page, "A")).toContainText(
    "+6 rows — this pair additionally sees Shared calendar, Private notes.",
  );
});

test("the app decides too, and every other pair sees only what it was granted", async ({ page }) => {
  await pick(page, "A", "owner-health-app");
  await pick(page, "B", "friend-social-app");
  await run(page);
  await expect
    .poll(() => graphs(page, "A"))
    .toEqual({ ...CALENDAR, ...HEALTH, ...NOTES, ...PROFILE });
  expect(await graphs(page, "B")).toEqual({ ...CALENDAR, ...PROFILE });

  await pick(page, "B", "anonymous-no-grant");
  await expect.poll(() => graphs(page, "B")).toEqual(PROFILE);
});

test("an edited query is restricted too, and a malformed one is reported", async ({ page }) => {
  await pick(page, "A", "owner-health-app");
  const editor = page.locator("#solid-pairs-query");
  await editor.fill(
    "SELECT ?reading WHERE { GRAPH ?g { ?r <http://schema.org/value> ?reading } } ORDER BY ?reading",
  );
  await run(page);
  await expect.poll(() => readRows(result(page, "A"))).toEqual([['"118/76"'], ['"61 bpm"']]);
  await expect(result(page, "B")).toContainText("No solutions.");

  // A Pod's data lives in named graphs, so the default graph is empty for everyone.
  await editor.fill("SELECT * WHERE { ?s ?p ?o }");
  await run(page);
  await expect(result(page, "A")).toContainText("No solutions.");

  await editor.fill("SELECT WHERE {");
  await run(page);
  await expect(result(page, "A").locator("pre").getByText(/pars|expected/i)).toBeVisible();

  await page.getByRole("button", { name: "Reset to demo query" }).click();
  await run(page);
  await expect.poll(() => graphs(page, "B")).toEqual(PROFILE);
});
