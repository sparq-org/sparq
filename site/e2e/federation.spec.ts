// The federation demo on /capabilities: the real planner, live in the tab from its own bundle.
//
// The expected plans are the captured answers in
// crates/sparq-fedplan-wasm/tests/fixtures/surface-federation.json, which that crate's tests
// check against the native planner. So this also checks that the shipped bundle, the page's
// request building and the page's captured sample all agree.
//
// The fallback test needs no bundle: it blocks the download. The live tests skip when the
// bundle is absent. The nightly sweep builds it (`npm run build:fedplan-wasm` in js/).
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { AxeBuilder } from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

import { WCAG_TAGS } from "./support/a11y";
import { gotoAppReady } from "./support/app-ready";
import { SCENARIOS } from "../src/lib/federation";

const BUNDLE = fileURLToPath(
  new URL("../public/wasm/fedplan/sparq_fedplan_wasm_bg.wasm", import.meta.url),
);
const NO_BUNDLE =
  "federation planner bundle absent: (cd ../js && npm run build:fedplan-wasm), then npm run sync-wasm";

async function openDemo(page: Page) {
  await gotoAppReady(page, "capabilities/");
  await page.getByRole("button", { name: /^Federation/ }).click();
  return page.locator('[data-demo-body="federation"]');
}

const state = (page: Page) => page.locator("[data-fed-state]");
const plan = (page: Page) => page.locator("[data-fed-plan]");
const steps = (page: Page) =>
  page
    .locator("[data-fed-step]")
    .evaluateAll((els) => els.map((e) => e.getAttribute("data-fed-step")));

test.describe("live planner", () => {
  test.skip(!existsSync(BUNDLE), NO_BUNDLE);

  let errors: string[];
  test.beforeEach(async ({ page }) => {
    errors = [];
    page.on("console", (m) => {
      if (m.type() === "error") errors.push(m.text());
    });
    page.on("pageerror", (e) => errors.push(String(e)));
  });
  test.afterEach(() => expect(errors).toEqual([]));

  test("the bundle loads only when the demo opens, and answers the sample as captured", async ({
    page,
  }) => {
    const bundleRequests: string[] = [];
    page.on("request", (r) => {
      if (r.url().includes("/wasm/fedplan/")) bundleRequests.push(r.url());
    });
    await gotoAppReady(page, "capabilities/");
    expect(bundleRequests).toEqual([]);
    await page.getByRole("button", { name: /^Federation/ }).click();
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    expect(bundleRequests).toHaveLength(2);

    for (const sc of SCENARIOS) {
      await page.getByRole("button", { name: sc.label }).click();
      await expect(page.locator("[data-fed-total]")).toHaveAttribute(
        "data-fed-total",
        String(sc.plan.totalCost),
      );
      await expect(plan(page)).toHaveAttribute("data-fed-plan", sc.plan.joinOrder.join());
      expect(await steps(page)).toEqual(sc.plan.steps.map((s) => s.algo));
    }
  });

  test("editing descriptors and options re-plans", async ({ page }) => {
    await openDemo(page);
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    const names = page.locator('[data-fed-pattern="1"]');
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000pubs ~900");

    // Fewer creator triples than names: the plan now starts from that pattern.
    await page.getByLabel("pubs dcterms:creator triples").fill("50");
    await expect(page.locator('[data-fed-pattern="0"] [data-fed-retained]')).toHaveText(
      "pubs ~50",
    );
    await expect(plan(page)).toHaveAttribute("data-fed-plan", /^0,/);

    // An endpoint that stops declaring the predicate is pruned for it.
    await page.getByRole("button", { name: "Remove foaf:name from pubs" }).click();
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000");
    await expect(names.locator("[data-fed-pruned]")).toHaveText(
      "pubs no foaf:name partitiongeo no foaf:name partition",
    );
    await page.getByRole("button", { name: "Add foaf:name to geo" }).click();
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000geo ~1,000");

    // 50 rows on the left: free requests make both joins bind joins, dear ones do not.
    await page.getByLabel("Request cost").fill("0");
    await expect.poll(() => steps(page)).toEqual(["Bind", "Bind"]);
    await page.getByLabel("Request cost").fill("1000");
    await expect.poll(() => steps(page)).toEqual(["Hash", "Hash"]);
    await page.getByLabel("Streaming threshold (rows)").fill("0");
    await expect.poll(() => steps(page)).toEqual(["Streaming", "Streaming"]);

    await page.getByRole("button", { name: "Reset" }).click();
    await expect(page.locator("[data-fed-total]")).toHaveAttribute("data-fed-total", "16700");
    await expect(page.getByLabel("pubs dcterms:creator triples")).toHaveValue("12000");
  });

  test("the demo has no automated accessibility violations", async ({ page }) => {
    await openDemo(page);
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    const { violations } = await new AxeBuilder({ page })
      .include('[data-demo-body="federation"]')
      .withTags([...WCAG_TAGS])
      .analyze();
    expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`)).toEqual([]);
  });

  test("a value the planner cannot take replaces the plan with the reason", async ({ page }) => {
    const demo = await openDemo(page);
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    const field = page.getByLabel("social foaf:knows triples");
    await field.fill("");
    await expect(demo.getByRole("alert")).toHaveText(
      "No plan: social: foaf:knows triples must be a whole number, zero or more.",
    );
    await expect(field).toHaveAttribute("aria-invalid", "true");
    await expect(plan(page)).toHaveCount(0);

    await field.fill("8000");
    await expect(plan(page)).toHaveAttribute("data-fed-plan", "1,0,2");

    // Refused by the planner itself, not by the page.
    await page
      .getByLabel("social {foaf:name, foaf:knows} foaf:knows per subject")
      .fill("1e307");
    await expect(demo.getByRole("alert")).toContainText("an estimate overflowed");
  });
});

test.describe("without the bundle", () => {
  // The COOP/COEP service worker would refetch the bundle past `page.route`.
  test.use({ serviceWorkers: "block" });

  test("the demo shows the captured output and says so", async ({ page }) => {
    await page.route("**/wasm/fedplan/**", (route) => route.abort());
    await openDemo(page);
    await expect(state(page)).toHaveAttribute("data-fed-state", "captured");
    await expect(page.getByText("The planner bundle did not load")).toBeVisible();
    await expect(page.getByLabel("social foaf:name triples")).toBeDisabled();
    await expect(page.getByLabel("Request cost")).toBeDisabled();

    // The presets still replay their captured plans.
    await page.getByRole("button", { name: "Bounded memory" }).click();
    await expect(page.locator("[data-fed-total]")).toHaveAttribute("data-fed-total", "19600");
    expect(await steps(page)).toEqual(["Bind", "Streaming"]);
  });

  test("on a phone the open demo does not widen the page", async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openDemo(page);
    await expect(plan(page)).toBeVisible();
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(0);
  });

  test("trying again loads the planner once it can be fetched", async ({ page }) => {
    test.skip(!existsSync(BUNDLE), NO_BUNDLE);
    await page.route("**/wasm/fedplan/**", (route) => route.abort());
    await openDemo(page);
    await expect(state(page)).toHaveAttribute("data-fed-state", "captured");
    await page.unroute("**/wasm/fedplan/**");
    await page.getByRole("button", { name: "Try again" }).click();
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    await expect(page.getByLabel("Request cost")).toBeEnabled();
  });
});
