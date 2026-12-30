// [FABLE-5] sq-ixc3.15 — ODRL policy tool spec (web persona).

import { webTest as test, webExpect as expect } from "../support/index.ts";
import { policyChecks } from "../support/insights.ts";

test("checks conflicts and compares both ways as the policy changes", async ({ page }) => {
  await policyChecks(page);
});

test("the browser runs the preview and gates each named graph for each requester", async ({ page }) => {
  await page.locator('[data-tool="odrl"]').click();
  await expect(page.locator("[data-odrl-tier]")).toContainText(/wasm/i);
  await expect(page.locator("[data-odrl-verdict-note]")).toContainText("does not enforce");
  const run = page.locator("[data-odrl-run]");
  await expect(run).toBeEnabled();
  await run.click();

  const a = page.locator("[data-odrl-pane-a]");
  const b = page.locator("[data-odrl-pane-b]");
  const all = page.locator("[data-odrl-pane-ungated]");
  await expect(page.locator('[data-odrl-decision-a="deny"]')).toBeVisible();
  await expect(a).toContainText("Public report");
  await expect(a).not.toContainText("Secret memo");
  await expect(page.locator("[data-odrl-hidden-a]")).toContainText("http://example.org/secret");
  await expect(page.locator('[data-odrl-decision-b="allow"]')).toBeVisible();
  await expect(b).toContainText("Secret memo");
  await expect(all).toContainText("Secret memo");

  await page.locator("[data-odrl-policy]").fill("bad @turtle");
  await expect(a).toHaveCount(0);
  await run.click();
  await expect(page.locator("[data-odrl-policy-error]")).toContainText(/denying everything/i);
  await expect(a).toContainText("(0 rows)");
  await expect(b).toContainText("(0 rows)");
  await expect(all).toContainText("Secret memo");
});

test("the browser preview says that it cannot run SERVICE", async ({ page }) => {
  await page.locator('[data-tool="odrl"]').click();
  await page.locator("[data-odrl-query]").fill("ASK { SERVICE SILENT <https://example.org/sparql> { ?s ?p ?o } }");
  await page.locator("[data-odrl-run]").click();
  await expect(page.locator("[data-odrl-error]")).toContainText("cannot run SERVICE");
});
