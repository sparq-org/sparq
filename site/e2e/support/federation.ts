import { AxeBuilder } from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { WCAG_TAGS } from "./a11y";
import { expect, openDemo } from "./surface-demo";

type State = "live" | "captured";

export const bundleRoute = "**/wasm/fedplan/**";
export const state = (page: Page) => page.locator("[data-fed-state]");
export const steps = (page: Page) =>
  page
    .locator("[data-fed-step]")
    .evaluateAll((els) => els.map((e) => e.getAttribute("data-fed-step")));

export async function openFederation(page: Page, expected: State) {
  if (expected === "captured") {
    await page.route(bundleRoute, (route) => route.abort());
  }
  const demo = await openDemo(page, "federation");
  await expect(state(page)).toHaveAttribute("data-fed-state", expected);
  return demo;
}

export async function checkAccessibility(page: Page) {
  const { violations } = await new AxeBuilder({ page })
    .include('[data-demo-body="federation"]')
    .withTags([...WCAG_TAGS])
    .analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(" ")}`)).toEqual([]);
}

export async function checkPhone(page: Page, expected: State) {
  await page.setViewportSize({ width: 390, height: 844 });
  const demo = await openFederation(page, expected);
  await expect(demo.locator("[data-fed-plan]")).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - window.innerWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
  await checkAccessibility(page);
}
