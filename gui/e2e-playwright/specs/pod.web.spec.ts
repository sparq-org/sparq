// The Import drawer's Pod tab in a browser: a public pod, a private one, and a re-fetch.

import { runInQueryTool, webTest as test, webExpect as expect } from "../support/index.ts";
import { openPodTab, openPrivateFolder, startPod, webId, type PodServer } from "../support/pod.ts";

type Page = import("@playwright/test").Page;

let server: PodServer;
test.beforeEach(async () => {
  server = await startPod();
});
test.afterEach(() => server.close());

async function count(page: Page, pattern: string): Promise<number> {
  await runInQueryTool(page, `SELECT (COUNT(*) AS ?n) { ${pattern} }`, "select");
  const cell = await page.locator("[data-result-kind] td").last().textContent();
  return Number(/\d+/.exec(cell ?? ""));
}

/** The user agrees on the provider's page, in the window that opens. */
const inPopup = (page: Page) => {
  const popup = page.waitForEvent("popup");
  return async () => {
    const window = await popup;
    await window.getByRole("link", { name: "Agree" }).click();
    await expect.poll(() => window.isClosed()).toBe(true);
  };
};

test("signs in, imports a folder, and finds what changed there", async ({ page }) => {
  const drawer = await openPrivateFolder(page, server, inPopup(page));
  await drawer.getByLabel("Choose everything here").check();
  await drawer.getByRole("button", { name: "Import 3 items" }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toHaveText("Imported 3 documents, 5 quads.");
  await page.keyboard.press("Escape");

  const notes = `${server.origin}/alice/notes/`;
  const inNotes = `GRAPH ?g { ?s ?p ?o } FILTER(STRSTARTS(STR(?g), "${notes}"))`;
  expect(await count(page, inNotes)).toBe(5);
  // The same blank node label in two documents is two nodes.
  expect(await count(page, `GRAPH ?g { ?s ?p ?x . ?x ?q ?o }`)).toBe(2);

  delete server.resources["/alice/notes/one"];
  server.resources["/alice/notes/old/four"] = { body: `<> <https://v.example/p> 4 .` };
  await page.locator(`[data-refetch-source="${notes}"]`).click();
  await expect(page.locator("[data-source-outcome]")).toHaveText("Imported 3 documents, 4 quads.");
  expect(await count(page, inNotes)).toBe(4);
  await expect(page.locator("[data-refetch-source]")).toHaveCount(1);
  expect(server.problems).toEqual([]);
});

test("the session outlives the drawer and ends with Sign out", async ({ page }) => {
  let drawer = await openPrivateFolder(page, server, inPopup(page));
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  drawer = await openPodTab(page);
  await drawer.getByRole("button", { name: "old", exact: true }).click();
  await expect(drawer.getByLabel("Choose three")).toBeChecked();

  await drawer.getByRole("button", { name: "Sign out" }).click();
  await expect(drawer.locator("[data-pod-folder]")).toHaveCount(0);
  await expect.poll(() => server.log).toContain("POST /revoke");
  await drawer.getByRole("button", { name: "Open", exact: true }).click();
  await expect(drawer.getByText("This is private.")).toBeVisible();
});

test("a public folder needs no account, and one step back leads out of a private one", async ({ page }) => {
  server.resources["/alice/public/"] = { public: true };
  server.resources["/alice/public/doc"] = { public: true, body: `<> <https://v.example/p> <https://v.example/o> .` };
  const drawer = await openPodTab(page);
  await drawer.getByLabel("WebID or address of a pod").fill(`${server.origin}/alice/`);
  await drawer.getByLabel("WebID or address of a pod").press("Enter");
  await drawer.getByRole("button", { name: "notes" }).click();
  await drawer.getByRole("button", { name: "Back to alice" }).click();
  await drawer.getByRole("button", { name: "public" }).click();
  await drawer.getByRole("button", { name: "Import 1 item" }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toHaveText("Imported 1 document, 1 quad.");
  expect(server.registered).toEqual([]);
});

test("at a provider, signing in opens the user's own pod", async ({ page }) => {
  const drawer = await openPodTab(page);
  await drawer.getByRole("button", { name: "Sign in" }).click();
  await drawer.getByLabel("Identity provider").fill(server.origin);
  const agree = inPopup(page);
  await drawer.getByRole("button", { name: "Sign in" }).click();
  await agree();
  await expect(drawer.locator("[data-pod-folder]")).toHaveAttribute("data-pod-folder", `${server.origin}/alice/`);
});

test("without a window there is a link, and the user can give up", async ({ page }) => {
  await page.evaluate(() => {
    window.open = () => null;
  });
  const drawer = await openPodTab(page);
  await drawer.getByRole("button", { name: "Sign in" }).click();
  await drawer.getByLabel("Identity provider").fill(server.origin);
  await drawer.getByRole("button", { name: "Sign in" }).click();
  const link = drawer.getByRole("link", { name: "Open the sign-in page" });
  await expect(link).toBeVisible();
  await drawer.getByRole("button", { name: "Cancel" }).click();
  await expect(link).toBeHidden();

  await drawer.getByRole("button", { name: "Sign in" }).click();
  const agree = inPopup(page);
  await link.click();
  await agree();
  await expect(drawer.locator("[data-signed-in]")).toHaveAttribute("data-signed-in", webId(server));
});

test("what cannot be opened has a reason", async ({ page }) => {
  const drawer = await openPodTab(page);
  const field = drawer.getByLabel("WebID or address of a pod");
  for (const [address, reason] of [
    ["alice", "Enter an address, such as a WebID or a pod."],
    [`${server.origin}/nobody`, "There is nothing at this address."],
  ]) {
    await field.fill(address);
    await field.press("Enter");
    await expect(drawer.getByRole("alert")).toHaveText(reason);
  }

  await drawer.getByRole("button", { name: "Sign in" }).click();
  for (const [address, reason] of [
    ["alice", "Enter an address, such as a WebID or a pod."],
    [`${server.origin}/alice/`, `${new URL(server.origin).host} does not answer as an identity provider.`],
  ]) {
    await drawer.getByLabel("Identity provider").fill(address);
    await drawer.getByLabel("Identity provider").press("Enter");
    await expect(drawer.getByRole("alert")).toHaveText(reason);
  }
  await expect.poll(() => page.context().pages().length, "no window stays open").toBe(1);
});
