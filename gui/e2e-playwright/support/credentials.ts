import { readFileSync } from "node:fs";
import type { Page } from "@playwright/test";
import { expect, waitForEngineReady } from "./index.ts";

const read = (name: string) =>
  readFileSync(new URL("../../app/test-support/credentials/" + name, import.meta.url), "utf8");
const pass = read("v2.jsonld");
const iri = "https://archive.example/pass/7";
const unknown = JSON.stringify({ "@context": "https://missing.example/context", id: iri });
const jwt = "eyJabc.def.ghi~abc~";

// The desktop persona has a fixed Turtle IPC response. Use the native test's
// input and expected quads for this journey. The web persona parses the file.
export async function desktopImports(page: Page) {
  await page.evaluate(({ pass, nquads, unknown, jwt }) => {
    const { core } = (window as unknown as {
      __TAURI__: { core: { invoke(cmd: string, args: { text?: string; format?: string }): Promise<unknown> } };
    }).__TAURI__;
    const original = core.invoke;
    core.invoke = async (cmd, args) => {
      if (cmd !== "load_text") return original(cmd, args);
      if (args.text === pass && args.format === "jsonld") {
        return { nquads, count: nquads.trim().split("\n").length, format: "jsonld" };
      }
      if (args.text === unknown) throw "Unknown context <https://missing.example/context>. Put the context in the document, or import the credential as Turtle or N-Quads.";
      if (args.text === jwt) throw "Signed JWT credentials cannot be imported yet.";
      throw new Error("Unexpected desktop import");
    };
  }, { pass, nquads: read("v2.nq"), unknown, jwt });
}

async function drop(page: Page, name: string, text: string) {
  await page.evaluate(({ name, text }) => {
    const dataTransfer = new DataTransfer();
    dataTransfer.items.add(new File([text], name));
    window.dispatchEvent(new DragEvent("drop", { dataTransfer, cancelable: true }));
  }, { name, text });
  return page.locator(`[data-file-row="${name}"]`);
}

export async function credentialJourney(page: Page, prepare?: (page: Page) => Promise<void>) {
  const trigger = page.locator("[data-workspace-trigger]");
  await trigger.press("Enter");
  await page.getByRole("button", { name: "Credentials workspace" }).press("Enter");
  const input = page.locator("[data-workspace-create-input]");
  await input.fill("Reading room");
  await input.press("Enter");
  const panel = page.locator('[data-tool-panel="credentials"]');
  await expect(panel.getByRole("button", { name: "Load sample credentials" })).toBeVisible();
  await expect(page.locator("[data-workspace-popover]")).toBeHidden();
  await trigger.click();
  await expect(page.locator("[data-workspace-item]").filter({ hasText: "Reading room" })).toContainText("Credentials");
  await page.keyboard.press("Escape");
  await page.reload();
  await waitForEngineReady(page);
  await prepare?.(page);
  await expect(trigger).toContainText("Reading room");
  await expect(panel).toBeVisible();

  await expect(await drop(page, "pass.jsonld", pass)).toContainText("12 quads imported");
  await page.keyboard.press("Escape");
  const row = panel.getByRole("article", { name: "Night archive pass" });
  await expect(row).toContainText("Night Archive (https://archive.example/)");
  await expect(row).toContainText("https://reader.example/7");
  await expect(row).toContainText("Data Integrity proof attached, not checked (example-suite)");
  await expect(row).toContainText("Has a status entry, not checked");
  const filter = panel.getByLabel("Filter credentials");
  await filter.fill("absent");
  await expect(row).toHaveCount(0);
  await filter.fill("reader.example");
  await expect(row).toBeVisible();
  await filter.press("Tab");
  const state = panel.getByLabel("Date state");
  await expect(state).toBeFocused();
  await state.selectOption({ label: "No dates given" });
  await expect(row).toHaveCount(0);
  await state.selectOption({ label: "All states" });
  await row.getByRole("button", { name: "Open in Browse" }).press("Enter");
  await expect(page.locator(`[data-entity-page="${iri}"]`)).toBeVisible();
  const tab = page.getByRole("tab", { name: "Credentials" });
  await tab.click();
  await row.getByRole("button", { name: "Open in Forms" }).click();
  await expect(page.locator("[data-form-focus-picker]")).toHaveValue(/archive\.example\/pass\/7/);
  await page.locator('[data-tool="query"]').click();
  const editor = page.locator("#repl-query");
  const original = "SELECT ?myDraft { ?myDraft ?p ?o }";
  await editor.fill(original);
  await tab.click();
  await row.getByRole("button", { name: "Query this credential" }).press("Enter");
  await expect(editor).toHaveValue(/SELECT DISTINCT.*\n.*archive\.example\/pass\/7/);
  await expect(page.locator('[data-tab="query"]')).toContainText("Run a query to see results");
  await page.keyboard.press("ControlOrMeta+k");
  await page.getByRole("option", { name: /SELECT \?myDraft/ }).click();
  await expect(editor).toHaveValue(original);
}

export async function refusedImports(page: Page) {
  const context = await drop(page, "unknown.jsonld", unknown);
  await expect(context).toContainText("https://missing.example/context");
  await expect(context).toContainText("Turtle or N-Quads");
  await page.keyboard.press("Escape");
  await expect(await drop(page, "signed.jwt", jwt)).toContainText("Signed JWT credentials cannot be imported yet");
}
