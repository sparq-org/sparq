import { test } from "../support/index.ts";
import { credentialJourney, desktopImports, refusedImports } from "../support/credentials.ts";

test("Credentials workspace, drop, filters and keyboard handoffs", async ({ page }) => {
  await credentialJourney(page, desktopImports);
});

test("the drawer shows native context and JWT refusals", async ({ page }) => {
  await desktopImports(page);
  await refusedImports(page);
});
