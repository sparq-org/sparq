// Page helpers shared by the graph-lens specs of both personas.

import { expect, type Page } from "@playwright/test";

export const EX = "http://example.org/";
/** `<http://example.org/name>` as N-Triples text. */
export const ex = (name: string): string => `<${EX}${name}>`;

export interface LensFile {
  name: string;
  start: string;
  expand: string;
  nodes?: string;
  edges?: string;
  panel?: string;
}

export async function openLensTool(page: Page): Promise<void> {
  await page.locator('[data-tool="graph-view"]').click();
  await page.locator('[data-graph-side="lens"]').click();
  await expect(page.locator("[data-lens-view]")).toBeVisible();
}

/** Import a lens file the way a person would receive one. */
export async function importLens(page: Page, lens: LensFile | string): Promise<void> {
  const text =
    typeof lens === "string"
      ? lens
      : JSON.stringify({ format: "sparq-graph-lens", version: 1, ...lens });
  await page.locator("[data-lens-file]").setInputFiles({
    name: "shared.lens.json",
    mimeType: "application/json",
    buffer: Buffer.from(text),
  });
}

/** Replace the live store with a pasted document (Turtle by default, or TriG). */
export async function importDocument(page: Page, document: string, format?: string): Promise<void> {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="paste"]').click();
  if (format) await drawer.locator("select").first().selectOption(format);
  await drawer.locator("textarea").first().fill(document);
  await drawer.getByRole("button", { name: "Replace store", exact: true }).click();
  await drawer.getByRole("button", { name: /Import \(replace store\)/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
}

/** Assert exactly which nodes and links are drawn, as N-Triples terms and triples. */
export async function expectGraph(page: Page, nodes: string[], links: string[]): Promise<void> {
  const drawn = (attribute: string) => () =>
    page
      .locator(`[data-lens-view] [${attribute}]`)
      .evaluateAll((els, name) => els.map((el) => el.getAttribute(name) ?? "").sort(), attribute);
  await expect.poll(drawn("data-graph-node")).toEqual([...nodes].sort());
  await expect.poll(drawn("data-graph-edge")).toEqual([...links].sort());
}

export function lensNode(page: Page, term: string) {
  return page.locator(`[data-lens-view] [data-graph-node='${term}']`);
}
