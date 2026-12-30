import { webTest as test, webExpect as expect } from "../support/index.ts";
import { credentialJourney, pass, refusedImports } from "../support/credentials.ts";

test("Credentials workspace, drop, filters and keyboard handoffs", async ({ page }) => {
  await credentialJourney(page);
});

test("unknown contexts and JWTs are refused", async ({ page }) => {
  await refusedImports(page);
});

test("the sample button imports both files in an ordinary workspace", async ({ page }) => {
  await page.locator('[data-tool="credentials"]').click();
  await page.getByRole("button", { name: "Load sample credentials" }).click();
  await expect(page.locator('[data-import-feedback="ok"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("article", { name: "Observatory pass" })).toBeVisible();
  await expect(page.getByRole("article", { name: "Fern garden entry" })).toBeVisible();
  await expect(page.getByLabel("Filter credentials")).toBeFocused();
  await page.setViewportSize({ width: 320, height: 640 });
  const panel = page.locator('[data-tool-panel="credentials"]');
  await expect.poll(() => panel.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
});

test("the empty state's Import button gives focus back, or to the list", async ({ page }) => {
  await page.locator('[data-tool="credentials"]').click();
  const button = page.locator("[data-credentials-empty]").getByRole("button", { name: "Import", exact: true });
  const drawer = page.locator("[data-import-drawer]");
  await button.click();
  await expect(drawer).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await expect(button).toBeFocused();

  await button.click();
  await drawer.locator('[data-import-tab="paste"]').click();
  await drawer.getByLabel("Format", { exact: true }).selectOption("jsonld");
  await drawer.locator("textarea").fill(pass);
  await drawer.getByRole("button", { name: /Import \(add to store\)/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByLabel("Filter credentials")).toBeFocused();
});

async function paste(page: import("@playwright/test").Page, text: string, fold = false) {
  await page.locator('[data-import-trigger="topbar"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="paste"]').click();
  if (fold) {
    await drawer.getByLabel("Format", { exact: true }).selectOption("jsonld");
    await drawer.getByLabel(/Preserve named graphs/).uncheck();
  }
  await drawer.locator("textarea").fill(text);
  await drawer.getByRole("button", { name: /Import \(add to store\)/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
}

test("an unticked Preserve named graphs puts proof facts in the default graph", async ({ page }) => {
  await paste(page, pass, true);
  await page.locator("#repl-query").fill("ASK { ?s <https://w3id.org/security#cryptosuite> ?o }");
  await page.getByRole("button", { name: "Run query" }).click();
  await expect(page.locator('[data-result-kind="ask"]')).toContainText("true");
});

const vc = "https://www.w3.org/2018/credentials#";
test("unread details make no claims and only match All states", async ({ page }) => {
  const subjects = Array.from({ length: 10001 }, (_, i) => `<urn:s${i}>`);
  await paste(page, `<urn:a> a <${vc}VerifiableCredential> ; <${vc}credentialSubject> ${subjects.join(",")} .`);
  await page.locator('[data-tool="credentials"]').click();
  const row = page.getByRole("article", { name: "urn:a" });
  await expect(row).toContainText("Details not read");
  await expect(row).not.toContainText(/proof|status|dates/i);
  await page.getByLabel("Date state").selectOption({ label: "No dates given" });
  await expect(row).toHaveCount(0);
});

test("refresh retains filters and returning through the switcher starts clean", async ({ page }) => {
  const trigger = page.locator("[data-workspace-trigger]");
  await trigger.click();
  await page.getByRole("button", { name: "Credentials workspace" }).click();
  await page.locator("[data-workspace-create-input]").fill("Passes");
  await page.locator("[data-workspace-create-confirm]").click();
  await expect(page.locator("[data-workspace-popover]")).toBeHidden();
  await paste(page, `<urn:a> a <${vc}VerifiableCredential> .`);
  const filter = page.getByLabel("Filter credentials");
  const state = page.getByLabel("Date state");
  await filter.fill("urn:a");
  await state.selectOption({ label: "No dates given" });
  await paste(page, `<urn:b> a <${vc}VerifiableCredential> .`);
  await expect(page.getByText(/of 2 shown/)).toBeVisible();
  await expect(filter).toHaveValue("urn:a");
  await expect(state).toHaveValue("No dates given");
  await trigger.click();
  await page.locator("[data-workspace-item]").filter({ hasText: "default workspace" }).click();
  await expect(trigger).toContainText("default workspace");
  await page.locator('[data-tool="browse"]').click();
  await trigger.click();
  await page.locator("[data-workspace-item]").filter({ hasText: "Passes" }).click();
  await expect(filter).toBeVisible();
  await expect(filter).toHaveValue("");
  await expect(state).toHaveValue("");
  await expect(page.getByText(/2 of 2 shown/)).toBeVisible();
});
