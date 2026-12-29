// Steps the journeys over the Forms tool share: seeding and asking the in-tab store from the
// Query tab, and opening the form of a resource.
import type { Locator, Page } from "@playwright/test";
import { webExpect as expect } from "./web-fixtures.ts";

export const EX = "http://example.org/";
export const PREFIXES = `PREFIX ex: <${EX}> PREFIX sh: <http://www.w3.org/ns/shacl#>
PREFIX dash: <http://datashapes.org/dash#> PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>`;

export async function runInEditor(page: Page, text: string, kind: "ask" | "update"): Promise<Locator> {
  await page.locator('[data-tool="query"]').click();
  await page.locator("#repl-query").fill(text);
  await page.getByRole("button", { name: "Run query" }).click();
  const result = page.locator(`[data-result-kind="${kind}"]`);
  await expect(result).toBeVisible();
  return result;
}

export async function ask(page: Page, pattern: string, expected: boolean): Promise<void> {
  const result = await runInEditor(page, `${PREFIXES} ASK { ${pattern} }`, "ask");
  await expect(result).toContainText(String(expected));
}

export async function openForm(page: Page, focus: string): Promise<Locator> {
  await page.locator('[data-tool="forms"]').click();
  const panel = page.locator('[data-tool-panel="forms"]');
  await panel
    .locator("[data-form-focus-picker]")
    .selectOption(JSON.stringify(["iri", `${EX}${focus}`, null, null]));
  await expect(panel.locator("[data-form-focus]").first()).toHaveText(`${EX}${focus}`);
  return panel;
}
