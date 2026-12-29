// "Report a problem" journey, desktop persona (#4137): what the dialog shows is what is shared,
// the user's data stays out of it unless they tick the box, and the browser is opened by the
// desktop shell because a new-tab link goes nowhere in its webview.
//
// Stable selectors: [data-report-trigger|dialog|text|include-query|query|open|link|notice|security]
// Determinism rules: NO waitForTimeout; web-first assertions only.

import { test, expect, readIpcLog } from "../support/index.ts";

/** Text that must never reach a report by default. */
const PRIVATE = ["patient", "acme", "fed.example.org"];

test.describe("report a problem", () => {
  test("shows the diagnostics without the query, its data, or the endpoints", async ({ page }) => {
    // Leave something private everywhere the app could pick it up from.
    await page.locator("[data-federation-control]").click();
    await page.locator("[data-federation-input]").fill("fed.example.org");
    await page.locator("[data-federation-add]").click();
    await expect(page.locator('[data-federation-entry="fed.example.org"]')).toBeVisible();
    await page.keyboard.press("Escape");
    await page.locator("#repl-query").fill("SELECT * { ?patient acme:name ?n }");
    await page.getByRole("button", { name: "Run query" }).click();
    await expect(page.locator('[data-result-kind="error"]')).toBeVisible();

    await page.getByRole("button", { name: "Report a problem" }).click();
    const text = page.locator("[data-report-text]");
    await expect(text).toHaveValue(/^App version: \d+\.\d+\.\d+$/m);
    await expect(text).toHaveValue(/^Running as: desktop app$/m);
    await expect(text).toHaveValue(/^User agent: Mozilla/m);
    await expect(text).toHaveValue(/^Active tool: query$/m);
    await expect(text).toHaveValue(/^Engine status: ready$/m);
    await expect(text).toHaveValue(/^Store size: \d+ quads$/m);
    await expect(text).toHaveValue(/^Inference mode: off$/m);
    await expect(text).toHaveValue(/^Last error: \[query\] error at \d+:\d+/m);

    const link = page.locator("[data-report-link]");
    for (const secret of PRIVATE) {
      expect((await text.inputValue()).toLowerCase()).not.toContain(secret);
      expect((await link.inputValue()).toLowerCase()).not.toContain(secret);
    }

    // The query joins only through its box, in full view, and leaves with it.
    const include = page.locator("[data-report-include-query]");
    await expect(include).not.toBeChecked();
    await include.check();
    await expect(page.locator("[data-report-query]")).toHaveValue(/\?patient acme:name/);
    await expect(link).toHaveValue(/patient/);
    await include.uncheck();
    await expect(page.locator("[data-report-query]")).toHaveCount(0);
    await expect(link).not.toHaveValue(/patient/);

    // An edit made to it here is kept for when the box is ticked again.
    await include.check();
    await page.locator("[data-report-query]").fill("my edited query");
    await include.uncheck();
    await include.check();
    await expect(page.locator("[data-report-query]")).toHaveValue("my edited query");
  });

  test("Escape closes the dialog straight after the palette opened it", async ({ page }) => {
    // Several rounds, because the closing palette took the key only most of the time.
    for (let round = 0; round < 8; round++) {
      await page.keyboard.press("ControlOrMeta+k");
      await page.getByPlaceholder(/Run a tool/).fill("report a problem");
      await page.keyboard.press("Enter");
      await page.keyboard.press("Escape");
      await expect(page.locator("[cmdk-root]")).toHaveCount(0);
      await expect(page.locator("[data-report-dialog]")).toHaveCount(0);
    }
  });

  test("Escape closes only a palette opened over the dialog, and the edits stay", async ({
    page,
  }) => {
    await page.getByRole("button", { name: "Report a problem" }).click();
    await page.locator("[data-report-text]").fill("my edited report");
    await page.keyboard.press("ControlOrMeta+k");
    await expect(page.locator("[cmdk-root]")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator("[cmdk-root]")).toHaveCount(0);
    await expect(page.locator("[data-report-text]")).toHaveValue("my edited report");

    await page.keyboard.press("Escape");
    await expect(page.locator("[data-report-dialog]")).toHaveCount(0);
  });

  test("opens the edited text in the system browser, from the palette", async ({ page }) => {
    await page.keyboard.press("ControlOrMeta+k");
    await page.getByPlaceholder(/Run a tool/).fill("report a problem");
    await page.keyboard.press("Enter");
    await page.locator("[data-report-text]").fill("only this");

    await page.locator("[data-report-open]").click();
    await expect(page.locator("[data-report-notice]")).toContainText(/Asked your browser/);
    await page.getByRole("radio", { name: "Suggest a feature" }).check();
    await page.locator("[data-report-open]").click();
    await page.locator("[data-report-security]").click();

    const opened = async () =>
      (await readIpcLog(page))
        .filter((e) => e.cmd === "open_project_page")
        .map((e) => (e.args as { url: string }).url);
    await expect.poll(async () => (await opened()).length).toBe(3);
    const [bug, feature, security] = await opened();
    expect(Object.fromEntries(new URL(bug).searchParams)).toEqual({
      template: "bug.yml",
      surface: "sparq GUI",
      logs: "only this",
    });
    expect(Object.fromEntries(new URL(feature).searchParams)).toEqual({
      template: "feature.yml",
      surface: "sparq GUI",
      context: "only this",
    });
    expect(security).toMatch(/\/SECURITY\.md$/);
  });

  test("says so when no browser starts, and when the text is too long for a link", async ({
    page,
  }) => {
    await page.evaluate(() => {
      const { core } = (
        window as unknown as { __TAURI__: { core: { invoke: (c: string) => Promise<unknown> } } }
      ).__TAURI__;
      core.invoke = () => Promise.reject("No browser could be started");
    });
    await page.getByRole("button", { name: "Report a problem" }).click();
    await expect(page.locator("[data-report-truncated]")).toHaveCount(0);
    await page.locator("[data-report-text]").fill("long ".repeat(3000));
    await expect(page.locator("[data-report-truncated]")).toBeVisible();
    await page.locator("[data-report-open]").click();
    await expect(page.locator("[data-report-notice]")).toContainText(/Could not start a browser/);
    await expect(page.locator("[data-report-link]")).toHaveValue(/^https:\/\/github\.com\//);
  });
});
