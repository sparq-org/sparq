// The federation demo on /capabilities: the real planner, live in the tab from its own bundle.
//
// The expected plans are the captured answers in
// crates/sparq-fedplan-wasm/tests/fixtures/surface-federation.json, which that crate's tests
// check against the native planner. So this also checks that the shipped bundle, the page's
// request building and the page's captured sample all agree.
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support/app-ready";
import {
  bundleRoute,
  checkAccessibility,
  checkPhone,
  openFederation,
  state,
  steps,
} from "./support/federation";
import { test as retryTest } from "./support/fixtures";
import { expect, requiresBundle, test } from "./support/surface-demo";
import { SCENARIOS } from "../src/lib/federation";

requiresBundle("fedplan/sparq_fedplan_wasm_bg.wasm");

const plan = (page: Page) => page.locator("[data-fed-plan]");

test.describe("live planner", () => {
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
    await openFederation(page, "live");
    const names = page.locator('[data-fed-pattern="1"]');
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000pubs ~900");

    // Fewer creator triples than names: the plan now starts from that pattern.
    await page.getByLabel("pubs dcterms:creator triples").fill("50");
    await expect(page.locator('[data-fed-pattern="0"] [data-fed-retained]')).toHaveText(
      "pubs ~50",
    );
    await expect(plan(page)).toHaveAttribute("data-fed-plan", /^0,/);

    // An endpoint that stops declaring the predicate is pruned for it.
    await page.getByRole("button", { name: "Remove foaf:name from pubs" }).press("Enter");
    await expect(page.getByRole("heading", { name: /^pubs/ })).toBeFocused();
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000");
    await expect(names.locator("[data-fed-pruned]")).toHaveText(
      "pubs no foaf:name partitiongeo no foaf:name partition",
    );
    await page.getByRole("button", { name: "Add foaf:name to geo" }).press("Enter");
    await expect(page.getByLabel("geo foaf:name triples")).toBeFocused();
    await expect(names.locator("[data-fed-retained]")).toHaveText("social ~2,000geo ~1,000");

    // 50 rows on the left: free requests make both joins bind joins, dear ones do not.
    await page.getByLabel("Request cost").fill("0");
    await expect.poll(() => steps(page)).toEqual(["Bind", "Bind"]);
    await page.getByLabel("Request cost").fill("1000");
    await expect.poll(() => steps(page)).toEqual(["Hash", "Hash"]);
    await page.getByLabel("Streaming threshold (rows)").fill("0");
    await expect.poll(() => steps(page)).toEqual(["Streaming", "Streaming"]);

    await page.getByRole("button", { name: "Reset" }).press("Enter");
    await expect(state(page)).toBeFocused();
    await expect(page.locator("[data-fed-total]")).toHaveAttribute("data-fed-total", "16700");
    await expect(page.getByLabel("pubs dcterms:creator triples")).toHaveValue("12000");
  });

  test("removing the last endpoint for a required pattern leaves nothing to send", async ({
    page,
  }) => {
    const demo = await openFederation(page, "live");
    await demo.getByRole("button", { name: "Remove dcterms:creator from pubs" }).press("Enter");
    await expect(demo.getByRole("button", { name: "Remove foaf:name from pubs" })).toBeFocused();
    await expect(demo).toContainText("The query has no results, so nothing would be sent");
    await expect(plan(page)).toHaveCount(0);
    await expect(demo.locator("[data-fed-total]")).toHaveCount(0);
  });

  test("the demo has no automated accessibility violations", async ({ page }) => {
    await openFederation(page, "live");
    await checkAccessibility(page);
  });

  test("the live demo fits on a phone and is accessible", async ({ page }) => {
    await checkPhone(page, "live");
  });

  test("a value the planner cannot take replaces the plan with the reason", async ({ page }) => {
    const demo = await openFederation(page, "live");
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

// The failed download intentionally logs a network error. Block the service
// worker so it cannot fetch the bundle past the route.
retryTest.describe("retry", () => {
  retryTest.use({ serviceWorkers: "block" });
  retryTest("trying again loads the planner once it can be fetched", async ({ page }) => {
    await openFederation(page, "captured");
    await page.unroute(bundleRoute);
    await page.getByRole("button", { name: "Try again" }).press("Enter");
    await expect(state(page)).toHaveAttribute("data-fed-state", "live");
    await expect(state(page)).toBeFocused();
    await expect(page.getByLabel("Request cost")).toBeEnabled();
  });
});
