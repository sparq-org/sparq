// [GPT-5.6] sq-3eukz — desktop Forms journey over the active workspace + mocked Tauri adapter.
import { test, expect, readIpcLog } from "../support/index.ts";
import { readFile } from "node:fs/promises";

const EX = "http://example.org/";

test.describe("forms-tool (desktop persona)", () => {
  test.beforeEach(async ({ page }) => {
    const fetched: string[] = [];
    page.on("request", (req) => {
      if (req.url().includes("sparq_forms_wasm")) fetched.push(req.url());
    });
    await page.locator('[data-tool="forms"]').click();
    await expect(page.locator('[data-tool-panel="forms"]')).toBeVisible();
    await expect(page.locator('[data-form-field="Workspace name"]')).toBeVisible();
    expect(fetched).toEqual([]);
  });

  test("focus, mode, and shape changes re-invoke Tauri with the complete workspace request", async ({
    page,
  }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    const picker = panel.locator("[data-form-focus-picker]");
    await expect(picker.locator("option")).toHaveCount(5);

    await picker.selectOption(JSON.stringify(["iri", `${EX}bob`, null, null]));
    await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}bob`);
    await expect(panel.getByRole("textbox", { name: "Workspace name" })).toHaveValue("Bob");

    let calls = (await readIpcLog(page)).filter((entry) => entry.cmd === "derive_form");
    let args = calls.at(-1)?.args as Record<string, unknown>;
    const options = () => args.options as Record<string, unknown>;
    expect(args.focus).toBe(`${EX}bob`);
    expect(args.dataset).toBe(args.shapes);
    expect(args.format).toBe("nquads");
    expect(options().mode).toBe("edit");
    expect(options().shape).toBeUndefined();

    await panel.locator('[data-form-mode-choice="view"]').click();
    await expect(panel.locator("[data-form-renderer]").first()).toHaveAttribute("data-form-mode", "view");
    calls = (await readIpcLog(page)).filter((entry) => entry.cmd === "derive_form");
    args = calls.at(-1)?.args as Record<string, unknown>;
    expect(args.focus).toBe(`${EX}bob`);
    expect(options().mode).toBe("view");
    expect(options().shape).toBe(`${EX}PersonShape`);

    await panel.locator("[data-form-shape-switcher]").selectOption({ label: "Auditable" });
    await expect
      .poll(async () => {
        const log = (await readIpcLog(page)).filter((entry) => entry.cmd === "derive_form");
        const last = log.at(-1)?.args as { options?: Record<string, unknown> } | undefined;
        return last?.options?.shape;
      })
      .toBe(`${EX}AuditableShape`);
  });

  test("desktop host fixture renders the shared FormDescription content", async ({ page }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    await expect(panel.locator('[data-form-derive-source]')).toContainText("Tauri");
    await expect(panel.locator('[data-form-group="declared"]')).toContainText("Workspace profile");
    await expect(panel.getByRole("textbox", { name: "Workspace name" })).toHaveValue("Alice");
  });

  test("manual JSON remains available and malformed input does not replace the host form", async ({
    page,
  }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    await panel.locator("[data-form-json-source]").evaluate((details: HTMLDetailsElement) => {
      details.open = true;
    });
    await panel
      .getByRole("textbox", { name: "FormDescription JSON" })
      .fill('{"mode":"edit","groups":[],"shapes":[]}');
    await panel.locator("[data-load-form-json]").click();
    await expect(panel.getByRole("alert")).toContainText("focus");
    await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}alice`);
  });

  test("manual form edits retain focus and widget choice, and are kept until discarded", async ({ page }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    const json = await readFile(new URL(
      "../../../crates/sparq-forms/tests/fixtures/person_groups.golden.json",
      import.meta.url,
    ), "utf8");
    await panel.locator("[data-form-json-source]").evaluate((details: HTMLDetailsElement) => {
      details.open = true;
    });
    await panel.getByRole("textbox", { name: "FormDescription JSON" }).fill(json);
    await panel.locator("[data-load-form-json]").click();

    const field = panel.locator('[data-form-field="Full name"]');
    await expect(field).toBeVisible();
    await expect(panel.getByRole("status").filter({ hasText: "Deriving the complete form" })).toBeHidden();
    const widget = field.locator("[data-widget-switcher]");
    await widget.selectOption({ label: "TextAreaEditor" });
    const input = field.getByRole("textbox", { name: "Full name", exact: true });
    await input.fill("Edited name");
    await expect(input).toBeFocused();
    await expect(field.locator('[data-field-editor="textarea"]')).toBeVisible();

    await panel.locator('[data-form-mode-choice="view"]').click();
    await expect(field).toContainText("Edited name");
    await panel.locator('[data-form-mode-choice="edit"]').click();
    await expect(field.locator('[data-field-editor="text"]')).toBeVisible();
    await expect(input).toHaveValue("Edited name");

    // Edits to a form from JSON are not dropped without a question either.
    const picker = panel.locator("[data-form-focus-picker]");
    const bob = JSON.stringify(["iri", `${EX}bob`, null, null]);
    await picker.selectOption(bob);
    await panel.locator("[data-form-leave-stay]").click();
    await expect(input).toHaveValue("Edited name");
    await picker.selectOption(bob);
    await panel.locator("[data-form-leave-discard]").click();
    await expect(panel.locator("[data-form-focus]")).toContainText(`${EX}bob`);
  });

  test("the native host reviews each edit and the commit runs in the workspace", async ({ page }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    const input = panel.getByRole("textbox", { name: "Workspace name" });
    await input.fill("A");
    await expect(input).toHaveAttribute("aria-invalid", "true");
    await expect(panel.getByText("The name is too short")).toBeVisible();

    // The native host has no store: it is sent the workspace with the edit.
    const reviews = (await readIpcLog(page)).filter((entry) => entry.cmd === "review_form");
    const request = JSON.parse((reviews.at(-1)?.args as { request: string }).request);
    expect(request.data).toContain(`<${EX}alice> <http://xmlns.com/foaf/0.1/name> "Alice"`);
    expect(request.edit.edited.groups[0].fields[0].values[0].term.value).toBe("A");

    await panel.locator("[data-form-commit]").click();
    await expect(panel.locator('[data-form-notice="blocked"]')).toContainText("new violations");
    await expect(panel.locator("[data-form-guard-report]")).toContainText("The name is too short");

    await input.fill("Alicia");
    await expect(input).not.toHaveAttribute("aria-invalid", "true");
    await panel.locator("[data-form-commit]").click();
    await expect(panel.locator('[data-form-notice="done"]')).toContainText("1 added, 1 removed");
    // The form is derived again from the changed store.
    await expect
      .poll(async () => {
        const calls = (await readIpcLog(page)).filter((entry) => entry.cmd === "derive_form");
        return (calls.at(-1)?.args as { dataset: string }).dataset.includes('"Alicia"');
      })
      .toBe(true);
    await expect(input).toHaveValue("Alicia");
    await expect(panel.locator("[data-form-draft-state]")).toHaveText("No unsaved edits");
  });

  test("an annotation of a value is edited and sent to the native host with it", async ({ page }) => {
    const panel = page.locator('[data-tool-panel="forms"]');
    await expect(panel.locator("[data-form-label]")).toHaveText("Alice (label)");
    await expect(panel.locator("[data-form-computed]")).toContainText("A");
    const annotation = panel.locator("[data-form-annotation]");
    await annotation.getByRole("textbox", { name: "Source" }).fill("payslip");
    await expect(panel.locator("[data-form-draft-state]")).not.toHaveText("Checking…");

    const reviews = (await readIpcLog(page)).filter((entry) => entry.cmd === "review_form");
    const request = JSON.parse((reviews.at(-1)?.args as { request: string }).request);
    const [value] = request.edit.edited.groups[0].fields[0].values;
    expect(value.annotations[0].groups[0].fields[0].values[0].term.value).toBe("payslip");
    await expect(annotation.getByRole("textbox", { name: "Source" })).toHaveValue("payslip");

    await panel.getByRole("button", { name: "Annotate Workspace name value 1" }).click();
    await expect(annotation).toHaveCount(2);
    await panel.locator('[data-form-mode-choice="view"]').click();
    await panel.locator("[data-form-leave-discard]").click();
    await expect(annotation).toHaveCount(1);
    await expect(annotation).toContainText("HR");
    await expect(panel.locator("[data-remove-annotation], [data-add-annotation]")).toHaveCount(0);
  });
});
