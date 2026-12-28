// The SPARQL editor's completion popup (browser persona): what it offers, that it never takes a
// key it was not given, and that focus stays in the editor. The sample graph is the data.
//
// Stable selectors:
//   #repl-query                — the Query tool's editor
//   role=listbox "Completions" — the popup's options
//
// Determinism rules: NO waitForTimeout; web-first assertions only.

import { webTest as test, webExpect as expect } from "../support/index.ts";
import type { Locator, Page } from "@playwright/test";

const TEXT_BUNDLE = "sparq_text_wasm_bg.wasm";

const editorOf = (page: Page): Locator => page.locator("#repl-query");
const popupOf = (page: Page): Locator => page.getByRole("listbox", { name: "Completions" });
const options = (page: Page): Locator => popupOf(page).getByRole("option");

/** Replaces the query, leaving the caret at its end, then types `typed` key by key. */
async function type(page: Page, query: string, typed: string): Promise<void> {
  await editorOf(page).fill(query);
  await editorOf(page).pressSequentially(typed);
}

test.describe("SPARQL completion (web persona)", () => {
  test("offers dataset terms while typing and inserts the chosen one", async ({ page }) => {
    const fetched: string[] = [];
    page.on("request", (request) => fetched.push(request.url()));
    const editor = editorOf(page);

    const query = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nSELECT * { ?s ";
    await type(page, query, "foaf:");
    await expect(options(page)).toHaveText([/^foaf:knows/, /^foaf:age/, /^foaf:name/, /^foaf:Person/], {
      useInnerText: true,
    });
    // Most used first. Nothing is chosen yet, and assistive technology hears how much there is to choose from.
    await expect(editor).not.toHaveAttribute("aria-activedescendant", /.+/);
    await expect(page.getByRole("status").filter({ hasText: "4 completions" })).toBeAttached();

    await editor.pressSequentially("k");
    await expect(options(page)).toHaveCount(1);
    await editor.press("ArrowDown");
    const active = await editor.getAttribute("aria-activedescendant");
    await expect(page.locator(`[id="${active}"]`)).toHaveAttribute("aria-selected", "true");
    await editor.press("Enter");
    await expect(editor).toHaveValue(`${query}foaf:knows`);
    await expect(editor).toBeFocused();
    await expect(popupOf(page)).toHaveCount(0);

    // Accepting is one step of the editor's own undo history.
    await editor.press("ControlOrMeta+z");
    await expect(editor).toHaveValue(`${query}foaf:k`);

    expect(fetched.filter((url) => url.endsWith(TEXT_BUNDLE))).toHaveLength(1);
  });

  test("does not load the text bundle before a dataset term is asked for", async ({ page }) => {
    const fetched: string[] = [];
    page.on("request", (request) => fetched.push(request.url()));
    await page.reload();
    await expect(page.getByRole("button", { name: "Run query" })).toBeEnabled();
    await type(page, "SELECT ?name { ?s ?p ", "?na");
    await expect(options(page)).toHaveText(["?name"]);
    expect(fetched.some((url) => url.includes("sparq_text_wasm"))).toBe(false);
  });

  test("finds a term by its label, with a typo, and by mouse", async ({ page }) => {
    const editor = editorOf(page);
    await type(page, "SELECT * { ", "carrol");
    await expect(popupOf(page)).toHaveCount(0);
    await editor.press("Control+Space");
    await expect(options(page)).toHaveText([/^ex:carol\s*Carol$/], { useInnerText: true });
    await options(page).first().click();
    await expect(editor).toHaveValue("SELECT * { ex:carol");
    await expect(editor).toBeFocused();
    // The prefix is new to the query, and the editor offers to declare it.
    await page.getByRole("button", { name: "Add prefix" }).click();
    await expect(editor).toHaveValue(/^PREFIX ex: <http:\/\/example\.org\/>/);
  });

  test("leaves Tab, Enter and Escape alone until an option is active", async ({ page }) => {
    const editor = editorOf(page);
    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveText(["?name"]);
    await editor.press("Tab");
    await expect(editor).toHaveValue("SELECT ?name { ?s ?p ?n  ");
    await expect(popupOf(page)).toHaveCount(0);

    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveText(["?name"]);
    await editor.press("Enter");
    await expect(editor).toHaveValue("SELECT ?name { ?s ?p ?n\n");

    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveText(["?name"]);
    await editor.press("Escape");
    await expect(popupOf(page)).toHaveCount(0);
    await expect(editor).toBeFocused();
    // Dismissed for this token; the shortcut still opens it, with the first option active.
    await editor.pressSequentially("a");
    await expect(editor).toHaveValue("SELECT ?name { ?s ?p ?na");
    await expect(popupOf(page)).toHaveCount(0);
    await editor.press("Control+Space");
    await expect(options(page)).toHaveAttribute("aria-selected", "true");
    await editor.press("Tab");
    await expect(editor).toHaveValue("SELECT ?name { ?s ?p ?name");
  });

  test("closes when the caret or the focus moves away, and running still works", async ({ page }) => {
    const editor = editorOf(page);
    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveCount(1);
    await editor.press("ArrowLeft");
    await expect(popupOf(page)).toHaveCount(0);

    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveCount(1);
    await editor.press("Control+Enter");
    await expect(popupOf(page)).toHaveCount(0);
    await expect(page.locator("[data-result-kind]")).toBeVisible();

    await type(page, "SELECT ?name { ?s ?p ", "?n");
    await expect(options(page)).toHaveCount(1);
    await editor.blur();
    await expect(popupOf(page)).toHaveCount(0);
  });

  test("the popup sits under the token it completes", async ({ page }) => {
    const editor = editorOf(page);
    await type(page, "SELECT ?name {\n  ?s ?p ", "?n");
    const near = await popupOf(page).boundingBox();
    await type(page, "SELECT ?name {\n\n\n\n  ?s ?p             ", "?n");
    await expect(options(page)).toHaveCount(1);
    const far = await popupOf(page).boundingBox();
    const frame = await editor.boundingBox();
    if (!near || !far || !frame) throw new Error("the popup and the editor must be laid out");
    expect(far.y).toBeGreaterThan(near.y);
    expect(far.x).toBeGreaterThan(near.x);
    expect(near.y).toBeGreaterThan(frame.y);
    expect(near.y).toBeLessThan(frame.y + 80);
  });

  test("says when there is more than it shows", async ({ page }) => {
    const editor = editorOf(page);
    const names = Array.from({ length: 21 }, (_, i) => `?long${i}`);
    await type(page, `SELECT ${names.slice(1).join(" ")} { ?s ?p `, "?lon");
    await expect(options(page)).toHaveCount(20);
    await expect(page.getByText("type more to see others")).toHaveCount(0);
    await type(page, `SELECT ${names.join(" ")} { ?s ?p `, "?lon");
    await expect(options(page)).toHaveCount(20);
    await expect(page.getByText("type more to see others")).toHaveCount(2);
    await expect(editor).toBeFocused();
  });

  test("follows updates to the store", async ({ page }) => {
    const editor = editorOf(page);
    const label = "<http://www.w3.org/2000/01/rdf-schema#label>";
    const update = async (sparql: string): Promise<void> => {
      await editor.fill(sparql);
      await page.getByRole("button", { name: "Run query" }).click();
      await expect(page.locator('[data-result-kind="update"]')).toBeVisible();
    };
    const lookUp = async (): Promise<void> => {
      await type(page, "SELECT * { ", "zanz");
      await editor.press("Control+Space");
    };
    await lookUp();
    await expect(page.getByText("No completions here.")).toBeVisible();
    await update(`INSERT DATA { <http://ex.test/z> ${label} "Zanzibar"@fr }`);
    await lookUp();
    await expect(options(page)).toHaveText([/^<http:\/\/ex\.test\/z>\s*Zanzibar$/], {
      useInnerText: true,
    });
    await editor.press("Escape");
    // Clear the last outcome, so that the next update's own is what is waited for.
    await editor.fill("ASK { ?s ?p ?o }");
    await editor.press("Control+Enter");
    await expect(page.locator('[data-result-kind="ask"]')).toBeVisible();
    await update(`DELETE DATA { <http://ex.test/z> ${label} "Zanzibar"@fr }`);
    await lookUp();
    await expect(page.getByText("No completions here.")).toBeVisible();
  });

  test("works in the other tools that use the editor", async ({ page }) => {
    await page.locator('[data-tool="plan"]').click();
    const editor = page.locator("#plan-query");
    await editor.fill("SELECT * { ?s ");
    await editor.pressSequentially("foaf:ag");
    await expect(options(page)).toHaveText([/^foaf:age/], { useInnerText: true });
    await editor.press("ArrowDown");
    await editor.press("Tab");
    await expect(editor).toHaveValue("SELECT * { ?s foaf:age");
  });
});
