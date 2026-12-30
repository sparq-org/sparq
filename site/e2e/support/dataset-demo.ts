import { AxeBuilder } from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import type { DemoQuery } from "../../src/lib/dataset-demo";
import { WCAG_TAGS } from "./a11y";
import { gotoAppReady } from "./app-ready";
import { expect, expectRows, openDemo } from "./surface-demo";

type Slug = "geosparql" | "vector";
const folder = (slug: Slug) => slug === "vector" ? "vectors" : "geo";

export async function capturedDemo(page: Page, slug: Slug) {
  // A valid module whose initialization fails exercises the fallback without a network error.
  await page.route(`**/wasm/${folder(slug)}/**`, (route) => route.fulfill({
    contentType: "application/javascript",
    body: 'export default () => { throw Error("offline") }',
  }));
  const demo = await openDemo(page, slug);
  await expect(demo.locator('[data-dataset-state="captured"]')).toContainText("Captured output");
  await expect(demo.getByRole("textbox")).toHaveCount(0);
  return demo;
}

export async function liveExamples(page: Page, slug: Slug, examples: DemoQuery[]) {
  const requests: string[] = [];
  page.on("request", (r) => {
    if (r.url().includes(`/wasm/${folder(slug)}/`)) requests.push(r.url());
  });
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  await page.route(`**/wasm/${folder(slug)}/*.wasm`, async (route) => {
    await gate;
    await route.continue();
  });
  await gotoAppReady(page, "capabilities/");
  expect(requests).toEqual([]);
  await page.locator(`[data-capability="${slug}"]`).click();
  const demo = page.locator(`[data-demo-body="${slug}"]`);
  const table = demo.locator(slug === "vector" ? "[data-vec-result]" : "[data-geo-result]");
  try {
    await expect(demo.locator('[data-dataset-state="loading"]')).toContainText("Captured output");
    await demo.getByRole("button", { name: "Run", exact: true }).click();
    await expectRows(table, examples[0].rows);
  } finally {
    release();
  }
  await expect(demo.locator('[data-dataset-state="live"]')).toBeVisible();
  expect(requests).toHaveLength(2);
  await expectRows(table, examples[0].rows);
  for (const q of examples) {
    await demo.getByRole("button", { name: q.caption, exact: true }).click();
    await expect(table).toHaveCount(0);
    await expect(demo.getByRole("textbox")).toHaveValue(q.sparql);
    await demo.getByRole("button", { name: "Run", exact: true }).click();
    await expectRows(table, q.rows);
  }
  return { demo, table };
}

export async function checkDataset(page: Page, slug: Slug) {
  await page.setViewportSize({ width: 390, height: 844 });
  const demo = await openDemo(page, slug);
  await expect(demo.locator('[data-dataset-state="live"]')).toBeVisible();
  const editor = demo.getByRole("textbox");
  await editor.fill("SELECT ?");
  await editor.press("Control+Enter");
  await expect(demo.getByRole("alert")).toBeVisible();
  await editor.fill("ASK { ?s ?p ?o }");
  await editor.press("Control+Enter");
  await expect(demo.getByRole("alert")).toHaveCount(0);
  await expect(demo.getByText("ASK returned true")).toBeVisible();
  await demo.getByRole("button", { name: "Reset query" }).click();
  await expect(demo.getByText("ASK returned true")).toHaveCount(0);
  await demo.getByRole("button", { name: "Run", exact: true }).click();
  await expect(demo.locator("table").first()).toBeVisible();
  await checkPhone(page, slug);
}

export async function checkPhone(page: Page, slug: Slug) {
  await page.setViewportSize({ width: 390, height: 844 });
  expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth)).toBeLessThanOrEqual(0);
  const { violations } = await new AxeBuilder({ page })
    .include(`[data-demo-body="${slug}"]`)
    .withTags([...WCAG_TAGS])
    .analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`)).toEqual([]);
}
