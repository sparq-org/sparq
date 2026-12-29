// [OPUS-5] sq-q4apb (#2644) — hosted-web Forms journeys over the REAL in-tab wasm bridge.
//
// The seeded workspace (gui/app/src/data/sample-graph.ts) carries no SHACL shapes, so the real
// derivation returns the read-only implicit "Other properties" group over the focus node's own
// triples — no declared group and no shape switcher. That is the honest hosted-web behaviour for
// this workspace.
import { webTest as test, webExpect as expect } from "../support/index.ts";

const EX = "http://example.org/";

test("the served wasm bundle derives the active workspace form in-tab, never demo data", async ({
  page,
}) => {
  const fetched: string[] = [];
  page.on("request", (req) => {
    if (req.url().includes("sparq_forms_wasm")) fetched.push(req.url());
  });
  await page.reload();
  await expect(page.getByRole("button", { name: "Run query" })).toBeEnabled();
  expect(fetched).toEqual([]);
  await page.locator('[data-tool="forms"]').click();
  const panel = page.locator('[data-tool-panel="forms"]');

  await expect(panel.locator("[data-form-derive-source]")).toContainText("WASM");
  expect(fetched.filter((url) => url.endsWith("_bg.wasm"))).toHaveLength(1);
  await expect(panel.locator("[data-form-unavailable]")).toHaveCount(0);
  await expect(panel.locator("[data-form-derive-error]")).toHaveCount(0);
  await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}alice`);

  // Off-shape workspace triples land in the implicit read-only "Other properties" group (rendered
  // collapsed), holding the values the live store carries — content the browser never rebuilds.
  const other = panel.locator('[data-form-group="other"]');
  await other.evaluate((details: HTMLDetailsElement) => {
    details.open = true;
  });
  await expect(other.locator('[data-form-field="name"]')).toContainText("Alice");
  await expect(other.locator('[data-form-field="city"]')).toContainText("London");

  // Manual JSON stays available alongside the derived form, and demo data is never rendered.
  await panel.locator("[data-form-json-source]").evaluate((details: HTMLDetailsElement) => {
    details.open = true;
  });
  await expect(panel.getByRole("textbox", { name: "FormDescription JSON" })).toHaveValue("");
  await expect(panel.getByText("order42", { exact: false })).toHaveCount(0);
});

test("focus and mode changes re-derive the whole description from the wasm engine", async ({
  page,
}) => {
  await page.locator('[data-tool="forms"]').click();
  const panel = page.locator('[data-tool-panel="forms"]');
  await expect(panel.locator("[data-form-derive-source]")).toContainText("WASM");

  await panel
    .locator("[data-form-focus-picker]")
    .selectOption(JSON.stringify(["iri", `${EX}carol`, null, null]));
  await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}carol`);

  // A new focus replaces the whole description: the values are Carol's, from the live store.
  const other = panel.locator('[data-form-group="other"]');
  await other.evaluate((details: HTMLDetailsElement) => {
    details.open = true;
  });
  await expect(other.locator('[data-form-field="name"]')).toContainText("Carol");
  await expect(other.locator('[data-form-field="name"]')).not.toContainText("Alice");

  await panel.locator('[data-form-mode-choice="view"]').click();
  await expect(panel.locator("[data-form-renderer]")).toHaveAttribute("data-form-mode", "view");
  await expect(panel.locator("[data-form-derive-error]")).toHaveCount(0);
});

test("a failed forms download can be retried without reloading the workspace", async ({ page }) => {
  await page.route("**/sparq_forms_wasm_bg.wasm", (route) => route.abort(), { times: 1 });
  await page.locator('[data-tool="forms"]').click();
  const panel = page.locator('[data-tool-panel="forms"]');
  await expect(panel.locator("[data-form-derive-error]")).toContainText("Could not load");
  await expect(panel.locator("[data-form-renderer]")).toHaveCount(0);
  await panel.getByRole("button", { name: "Retry form" }).click();
  await expect(panel.locator("[data-form-derive-source]")).toContainText("WASM");
  await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}alice`);
  await expect(panel.locator("[data-form-derive-error]")).toHaveCount(0);
});
