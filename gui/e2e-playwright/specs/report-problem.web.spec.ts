// "Report a problem", browser persona (#4137): an ordinary new-tab link carries the text shown,
// "Copy text" copies the text shown, and the app itself makes no request.
//
// Determinism rules: NO waitForTimeout; web-first assertions only.

import { webTest as test, webExpect as expect } from "../support/index.ts";

test.describe("report-problem (web persona)", () => {
  test("links to the prefilled form and copies the same text, without any request", async ({
    page,
    context,
  }) => {
    await context.grantPermissions(["clipboard-read", "clipboard-write"]);
    const requests: string[] = [];
    page.on("request", (r) => requests.push(r.url()));

    await page.getByRole("button", { name: "Report a problem" }).click();
    const text = page.locator("[data-report-text]");
    await expect(text).toHaveValue(/^Running as: web app$/m);
    await expect(text).toHaveValue(/^Last error: none since the app started$/m);
    const shown = await text.inputValue();

    const link = page.locator("[data-report-open]");
    await expect(link).toHaveAttribute("target", "_blank");
    const url = new URL((await link.getAttribute("href")) ?? "");
    expect(url.origin + url.pathname).toBe("https://github.com/sparq-org/sparq/issues/new");
    expect(url.searchParams.get("logs")).toBe(shown);

    await page.locator("[data-report-copy]").click();
    await expect(page.locator("[data-report-notice]")).toHaveText("Copied the text.");
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(shown);

    // The desktop-only fallback has no place here.
    await expect(page.locator("[data-report-link]")).toHaveCount(0);
    expect(requests.filter((r) => !r.startsWith("http://127.0.0.1"))).toEqual([]);
  });
});
