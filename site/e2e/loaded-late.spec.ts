// Parts of the site's frame that are not in a page's first load: the command palette and the menu on
// a narrow screen (src/lib/use-when-idle.ts), and the messages (src/components/toaster.tsx). They have
// to work all the same, however early somebody asks for them. What the palette does once it is open is
// in command-palette.spec.ts; that the first load stays without them, scripts/check-bundle.mjs checks.
import { expect, gotoAppReady, test } from "./support";
import { BasePage } from "./support/page-objects/base-page";
import type { Page } from "@playwright/test";

const menuButton = (page: Page) => page.getByRole("button", { name: "Open navigation" });
const menu = (page: Page) => page.getByRole("dialog", { name: "Navigation" });

test.describe("the menu on a narrow screen", () => {
  test.use({ viewport: { width: 390, height: 844 } });

  test("opens, leads to a page and gives the focus back", async ({ page }) => {
    await gotoAppReady(page, "papers/");
    await expect(menuButton(page)).toHaveAttribute("aria-expanded", "false");
    await menuButton(page).click();
    await expect(menu(page)).toBeVisible();
    await expect(menu(page).getByRole("link", { name: "Papers" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    await page.keyboard.press("Escape");
    await expect(menu(page)).toHaveCount(0);
    await expect(menuButton(page)).toBeFocused();

    await menuButton(page).click();
    await menu(page).getByRole("link", { name: "Benchmarks" }).click();
    await expect(page).toHaveURL(/\/benchmarks\/$/);
    await expect(menu(page)).toHaveCount(0);
  });
});

test.describe("before the browser was ever idle", () => {
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => {
      window.requestIdleCallback = () => 0;
    });
  });

  test("the palette opens on its shortcut", async ({ page }) => {
    await gotoAppReady(page, "papers/");
    const dialog = await new BasePage(page).openCommandPalette();
    await expect(dialog.getByRole("combobox")).toBeFocused();
  });

  test("a palette that can't load leaves the page usable, and opens later", async ({ page }) => {
    await gotoAppReady(page, "papers/");
    const url = page.url();
    let offline = true;
    let refused = 0;
    await page.route("**/_next/static/chunks/**", (route) => {
      if (!offline) return route.fallback();
      refused += 1;
      return route.abort();
    });
    await page.keyboard.press(`${BasePage.paletteModifier}+KeyK`);
    await expect.poll(() => refused).toBeGreaterThan(0);
    const trigger = new BasePage(page).commandPaletteTrigger();
    await expect(trigger).toHaveAttribute("aria-expanded", "false");
    offline = false;

    await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
    expect(page.url()).toBe(url);
    await trigger.click();
    await expect(new BasePage(page).commandPalette()).toBeVisible();
  });
});

test("only a page that can show a message has a place for one, before the first message", async ({
  page,
}) => {
  // Screen readers announce what appears in a live region that is already there.
  const messages = page.getByRole("region", { name: /^Notifications/ });
  await gotoAppReady(page, "papers/");
  await expect(messages).toHaveCount(0);

  await gotoAppReady(page, "showcase/verifiable-credentials/");
  await expect(messages).toHaveAttribute("aria-live", "polite");
  await page.getByRole("tab", { name: "Paste", exact: true }).click();
  await page.getByLabel("Format", { exact: true }).selectOption("turtle");
  await page.getByPlaceholder(/"VerifiableCredential"/).fill("not Turtle");
  await page.getByRole("button", { name: "Add pasted credential", exact: true }).click();
  await expect(messages.getByText("Could not parse the credential")).toBeVisible();
});
