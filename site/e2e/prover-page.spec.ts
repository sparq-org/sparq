// The prover page is the only one with a service worker (src/lib/prover-page.ts). Every other page
// loads once and talks to the network itself, and the prover page is isolated, so it has threads.
import { expect, gotoAppReady, test } from "./support";
import type { Page } from "@playwright/test";

// A route on the context would come between the service worker and its requests (e2e/support/README.md).
test.use({ hermeticNetwork: false });

const PROVER_ROUTE = "showcase/zk-car-hire/";
// The page, and the scripts of its threads.
const SCOPES = ["/sparq/_next/static/", `/sparq/${PROVER_ROUTE}`];

/** The scopes of all service workers of this browser. */
function workerScopes(page: Page): Promise<string[]> {
  return page.evaluate(async () => {
    const registrations = await navigator.serviceWorker.getRegistrations();
    return registrations.map((r) => new URL(r.scope).pathname).sort();
  });
}

/** Count the documents that the tab asks for, from now on. */
function countDocuments(page: Page): () => string[] {
  const urls: string[] = [];
  page.on("request", (request) => {
    if (request.isNavigationRequest() && request.frame() === page.mainFrame()) {
      urls.push(new URL(request.url()).pathname);
    }
  });
  return () => urls;
}

const isolated = (page: Page) => page.evaluate(() => window.crossOriginIsolated);

for (const route of ["", "capabilities/", "surface/sparql/"]) {
  test(`/${route} loads once and has no service worker`, async ({ page }) => {
    const documents = countDocuments(page);
    await gotoAppReady(page, route);
    await expect(page.locator("[data-app-ready]").first()).toBeAttached();
    await expect(page.locator('script[src$="coi-serviceworker.js"]')).toHaveCount(0);
    expect(await workerScopes(page)).toEqual([]);
    expect(documents()).toEqual([`/sparq/${route}`]);
  });
}

test("the prover page opened directly becomes isolated", async ({ page }) => {
  await gotoAppReady(page, PROVER_ROUTE);
  expect(await isolated(page)).toBe(true);
  expect(await workerScopes(page)).toEqual(SCOPES);
});

test("a link that somebody points at opens the prover page isolated at its first load", async ({
  page,
}) => {
  await gotoAppReady(page, "");
  const link = page.locator(`main a[href="/sparq/${PROVER_ROUTE}"]`).first();
  await link.scrollIntoViewIfNeeded();
  await link.hover();
  await expect.poll(() => workerScopes(page)).toEqual(SCOPES);

  const documents = countDocuments(page);
  await link.click();
  await page.waitForURL(`**/${PROVER_ROUTE}`);
  await expect(page.locator("[data-app-ready]").first()).toBeAttached();
  expect(await isolated(page)).toBe(true);
  expect(documents()).toEqual([`/sparq/${PROVER_ROUTE}`]);
});

test("the command palette opens the prover page isolated at its first load", async ({ page }) => {
  await gotoAppReady(page, "");
  const documents = countDocuments(page);
  await page.keyboard.press("Control+KeyK");
  await page.getByRole("dialog", { name: "Command palette" }).getByRole("combobox").fill("car-hire");
  await page.keyboard.press("Enter");
  await page.waitForURL(`**/${PROVER_ROUTE}`);
  await expect(page.locator("[data-app-ready]").first()).toBeAttached();
  expect(await isolated(page)).toBe(true);
  expect(documents()).toEqual([`/sparq/${PROVER_ROUTE}`]);
});

test("the worker that earlier versions registered for the whole site is removed", async ({ page }) => {
  await gotoAppReady(page, "");
  await page.evaluate(async () => {
    await navigator.serviceWorker.register("/sparq/coi-serviceworker.js");
    await navigator.serviceWorker.ready;
  });
  expect(await workerScopes(page)).toEqual(["/sparq/"]);

  await page.reload({ waitUntil: "domcontentloaded" });
  await expect.poll(() => workerScopes(page)).toEqual([]);
});
