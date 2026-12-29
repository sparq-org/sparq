// [SONNET-4.6] sq-ymr2e.5 — keyboard-spine journey: Ctrl+Enter runs the query; Ctrl-K opens
// the command palette.
//
// Exercises two keyboard paths wired in query-workbench.tsx + command-palette.tsx:
//
//   Ctrl+Enter (⌘↵) — the onKeyDown handler on the SPARQL editor textarea; same path as the
//                      Run query button.  Fires onRun("run") when metaKey || ctrlKey + Enter.
//
//   Ctrl-K / ⌘K    — the global keydown listener in CommandPaletteProvider; toggles the
//                     command palette dialog open/closed.
//
// Stable selectors:
//   #repl-query                        — the SPARQL editor textarea (id in sparql-editor.tsx)
//   button "Run query"                 — the run button (text match)
//   [data-result-kind="select"]        — a successful SELECT result
//   [data-result-kind="error"]         — an engine-rejected query
//   dialog / [role="dialog"]           — the command palette dialog (Radix UI DialogContent)
//   DialogPrimitive.Title "Command palette" (sr-only) — the accessible dialog title
//
// Determinism rules: NO waitForTimeout; web-first assertions only.

import { test, expect } from "../support/index.ts";

test.describe("keyboard-spine", () => {
  test("Ctrl+Enter runs the current query (same effect as clicking Run query)", async ({
    page,
  }) => {
    // Focus the SPARQL editor by clicking it.
    const editor = page.locator("#repl-query");
    await expect(editor).toBeVisible();
    await editor.click();

    // Press Ctrl+Enter — the onKeyDown handler in WorkbenchSparqlEditor calls e.preventDefault()
    // then onRun("run").
    await page.keyboard.press("Control+Enter");

    // The query should run and show a result (either select or error depending on parse success).
    await expect(
      page.locator('[data-result-kind="select"], [data-result-kind="error"]'),
    ).toBeVisible();
  });

  test("Ctrl-K opens the command palette dialog", async ({ page }) => {
    // The global keydown listener on `document` intercepts Ctrl-K and toggles the palette.
    await page.keyboard.press("Control+k");

    // Radix UI DialogContent renders a [role="dialog"] element.
    // The accessible title "Command palette" is rendered as an sr-only element inside the dialog.
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();

    // The accessible title text is present (even though it is visually hidden).
    await expect(page.getByText("Command palette", { exact: true })).toBeAttached();

    // The highlighted command is announced at once, and again after typing.
    const input = dialog.getByRole("combobox");
    const active = dialog.locator('[role="option"][aria-selected="true"]');
    await expect(active).toHaveCount(1);
    const openId = (await active.getAttribute("id")) ?? "";
    expect(openId).not.toBe("");
    await expect(input).toHaveAttribute("aria-activedescendant", openId);
    await input.fill("import");
    await expect(active).toContainText(/import/i);
    const typedId = (await active.getAttribute("id")) ?? "";
    expect(typedId).not.toBe(openId);
    await expect(input).toHaveAttribute("aria-activedescendant", typedId);

    // Pressing Escape closes the palette (Radix UI handles this natively).
    await page.keyboard.press("Escape");
    await expect(dialog).not.toBeVisible();
  });

  test("the open-tool tabs: arrow keys select, Delete closes, one Tab stop", async ({ page }) => {
    const strip = page.getByRole("tablist", { name: "Open tools" });
    const tabs = strip.getByRole("tab");
    const selected = strip.getByRole("tab", { selected: true });
    const tabStops = strip.locator('[tabindex="0"]');
    await expect(tabs).toHaveCount(1);
    const first = ((await tabs.textContent()) ?? "").trim();

    // Delete never closes the last tab.
    await selected.focus();
    await page.keyboard.press("Delete");
    await expect(tabs).toHaveCount(1);

    for (const tool of ["SHACL", "Server"]) {
      await page.keyboard.press("Control+k");
      await page.getByRole("combobox").fill(tool);
      await page.keyboard.press("Enter");
      await expect(selected).toContainText(tool);
    }
    await expect(tabs).toHaveCount(3);
    await expect(tabStops).toHaveCount(1);

    await selected.focus();
    await page.keyboard.press("ArrowRight"); // wraps from the last tab to the first
    await expect(selected).toBeFocused();
    await expect(selected).toHaveText(first);
    await expect(page.getByRole("tabpanel", { name: first })).toBeVisible();
    await page.keyboard.press("End");
    await expect(selected).toContainText("Server");
    await page.keyboard.press("ArrowLeft");
    await expect(selected).toBeFocused();
    await expect(selected).toContainText("SHACL");
    await expect(tabStops).toHaveCount(1);

    // Closing the focused tab hands the focus to the tab that is selected next.
    await page.keyboard.press("Delete");
    await expect(tabs).toHaveCount(2);
    await expect(selected).toBeFocused();

    // The pointer still has its close button.
    await strip.locator("[data-close-tab]").last().click();
    await expect(tabs).toHaveCount(1);
    await expect(strip.locator("[data-close-tab]")).toHaveCount(0);
  });

  test("the palette returns the focus, or gives it to the selected tab when its owner is gone", async ({
    page,
  }) => {
    const selected = page
      .getByRole("tablist", { name: "Open tools" })
      .getByRole("tab", { selected: true });
    const run = async (command: string) => {
      await page.keyboard.press("Control+k");
      await page.getByRole("combobox").fill(command);
      await page.keyboard.press("Enter");
      await expect(page.getByRole("dialog")).toHaveCount(0);
    };
    const editor = page.locator("#repl-query");
    await editor.click();
    await page.keyboard.press("Control+k");
    await expect(page.getByRole("combobox")).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(editor).toBeFocused();

    // Opening another tool hides the editor.
    await run("SHACL");
    await expect(selected).toContainText("SHACL");
    await expect(selected).toBeFocused();

    // Closing the focused tab removes it.
    await run("Close the active tab");
    await expect(selected).toContainText("Query");
    await expect(selected).toBeFocused();
  });

  test("the import drawer's method tabs follow the arrow keys", async ({ page }) => {
    await page.locator('[data-import-trigger="topbar"]').click();
    const strip = page.getByRole("tablist", { name: "Import method" });
    const selected = strip.getByRole("tab", { selected: true });
    await selected.focus();
    await page.keyboard.press("ArrowLeft");
    await expect(selected).toHaveText("Paste");
    await expect(selected).toBeFocused();
    await expect(strip.locator('[tabindex="0"]')).toHaveCount(1);
    await page.keyboard.press("Home");
    await expect(selected).toHaveText("File");
  });
});
