// Drives the Query tool as a means to an end: a spec that needs particular data in the store, or
// the answer to a query, without going through the import drawer.

import { expect, type Page } from "@playwright/test";

/** Runs SPARQL in the Query tool and waits for that kind of result. Leaves the Query tab open. */
export async function runInQueryTool(
  page: Page,
  sparql: string,
  kind: "select" | "ask" | "graph" | "update",
): Promise<void> {
  await page.locator('[data-tool="query"]').click();
  await page.locator("#repl-query").fill(sparql);
  await page.getByRole("button", { name: "Run query" }).click();
  await expect(page.locator(`[data-result-kind="${kind}"]`)).toBeVisible();
}

/** Replaces the whole store with the given SPARQL quad data (`GRAPH` blocks allowed). */
export async function replaceStore(page: Page, prefixes: string, quads: string): Promise<void> {
  await runInQueryTool(page, `${prefixes}\nCLEAR ALL ; INSERT DATA {\n${quads}\n}`, "update");
}
