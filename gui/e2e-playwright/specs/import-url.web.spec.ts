// The Import drawer's URL tab: documents as servers of linked data send them.
import { runInQueryTool, webTest as test, webExpect as expect } from "../support/index.ts";

type Page = import("@playwright/test").Page;

const P = "https://vocab.example/p";

async function importUrl(page: Page, url: string) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="url"]').click();
  await drawer.locator('input[type="url"]').fill(url);
  await drawer.getByRole("button", { name: /^Import/ }).click();
  return drawer;
}

for (const [name, type, body] of [
  ["Turtle", "text/turtle", `<#me> <${P}> <friend> .`],
  ["JSON-LD", "application/ld+json", `{ "@id": "#me", "${P}": { "@id": "friend" } }`],
]) {
  test(`${name} with short addresses, found after a redirect`, async ({ page }) => {
    const accepted: string[] = [];
    await page.route("**/people/**", (route) => {
      accepted.push(route.request().headers().accept);
      return route.fulfill({ contentType: type, body });
    });
    // Playwright cannot redirect a fetch, so the page says where the response came from.
    await page.evaluate(() => {
      const original = window.fetch;
      window.fetch = async (input, init) => {
        const response = await original(input, init);
        return String(input).endsWith("/people/id#me")
          ? Object.defineProperty(response, "url", { value: "https://pod.example/people/card" })
          : response;
      };
    });
    const drawer = await importUrl(page, "http://localhost/people/id#me");
    await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
    expect(accepted[0]).toContain("text/turtle");

    await page.keyboard.press("Escape");
    const ask = `ASK { <https://pod.example/people/card#me> <${P}> <https://pod.example/people/friend> }`;
    await runInQueryTool(page, ask, "ask");
    await expect(page.locator('[data-result-kind="ask"]')).toContainText("true");
  });
}

test("a web page says that it is none", async ({ page }) => {
  await page.route("**/about", (route) =>
    route.fulfill({ contentType: "text/html", body: "<!doctype html><title>About</title>" }),
  );
  const drawer = await importUrl(page, "http://localhost/about");
  await expect(drawer.locator('[data-import-feedback="error"]')).toContainText("a web page, not RDF");
});
