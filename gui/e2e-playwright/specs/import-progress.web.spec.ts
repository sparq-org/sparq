// The ingest meter during an import in the browser: a percentage appears exactly when the size is
// known, and a document parsed in slices is the same graph as one parsed whole.
import { webTest as test, webExpect as expect } from "../support/index.ts";

type Page = import("@playwright/test").Page;

interface PageDownload {
  /** Deliver the next bytes, or end the body with `null`. */
  push: (text: string | null) => void;
}

const LINE = "<http://ex/s> <http://ex/p> <http://ex/o> .\n";

/**
 * Serve `/slow.nt` from inside the page, one part whenever the test says so. A real response
 * cannot be held half-way without timing.
 */
async function serveInParts(page: Page, headers: Record<string, string>) {
  await page.evaluate((headers) => {
    const fetchForReal = window.fetch;
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        (window as unknown as { download: PageDownload }).download = {
          push: (text) =>
            text === null ? controller.close() : controller.enqueue(new TextEncoder().encode(text)),
        };
      },
    });
    window.fetch = (input, init) =>
      String(input).endsWith("/slow.nt")
        ? Promise.resolve(new Response(body, { headers }))
        : fetchForReal(input, init);
  }, headers);
}

const push = (page: Page, text: string | null) =>
  page.evaluate(
    (text) => (window as unknown as { download: PageDownload }).download.push(text),
    text,
  );

async function startUrlImport(page: Page) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="url"]').click();
  await drawer.locator('input[type="url"]').fill("http://localhost/slow.nt");
  await drawer.getByRole("button", { name: /^Import/ }).click();
  return drawer;
}

test("a download of known size shows how much of it has arrived", async ({ page }) => {
  await serveInParts(page, { "content-length": String(4 * LINE.length) });
  const drawer = await startUrlImport(page);
  const bar = drawer.getByRole("progressbar", { name: "Importing slow.nt" });
  await expect(bar).toHaveAttribute("aria-valuenow", "0");

  await push(page, LINE);
  await expect(bar).toHaveAttribute("aria-valuenow", "25");
  await push(page, LINE + LINE);
  await expect(bar).toHaveAttribute("aria-valuenow", "75");
  await expect(drawer.locator("[data-ingest-step]")).toContainText("downloading 75%");
  // The status bar shows the same import.
  await expect(page.locator("footer [data-ingest-step]")).toContainText("downloading 75%");

  await push(page, LINE);
  await push(page, null);
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await expect(bar).toHaveCount(0);
});

test("a download of unknown size shows no percentage", async ({ page }) => {
  await serveInParts(page, {});
  const drawer = await startUrlImport(page);
  await push(page, LINE);
  const bar = drawer.getByRole("progressbar", { name: "Importing slow.nt" });
  await expect(bar).toHaveAttribute("aria-valuetext", "downloading");
  await expect(bar).not.toHaveAttribute("aria-valuenow");
  await expect(drawer.locator("[data-ingest-step]")).not.toContainText(/%|left/);

  await push(page, null);
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
});

/** Import `text` as a file and return how many quads the drawer says it added. */
async function importFile(page: Page, name: string, text: string) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="file"]').click();
  await drawer
    .locator("[data-web-file-input]")
    .setInputFiles({ name, mimeType: "application/n-triples", buffer: Buffer.from(text) });
  await expect(drawer.locator(`[data-file-row="${name}"]`)).toBeVisible();
  await drawer.getByRole("button", { name: /^Import/ }).click();
  return drawer;
}

const NODES = 20_000;
/** A ring of blank nodes: every slice of it refers to nodes of its neighbours. */
const RING = Array.from(
  { length: NODES },
  (_, i) => `_:n${i} <http://ex/next> _:n${(i + 1) % NODES} .\n`,
).join("");

test("a file parsed in slices keeps its blank nodes connected", async ({ page }) => {
  // The first statement again at the end: one quad, in two slices.
  const drawer = await importFile(page, "ring.nt", RING + RING.slice(0, RING.indexOf("\n") + 1));
  await expect(drawer.locator('[data-import-feedback="ok"]')).toContainText("20,000 quads added");
  await drawer.getByRole("button", { name: "Close import drawer" }).click();

  await page
    .locator("#repl-query")
    .fill("SELECT (COUNT(*) AS ?n) WHERE { ?a <http://ex/next> ?b . ?b <http://ex/next> ?c }");
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  await expect(page.locator('[data-result-kind="select"]')).toContainText(/\b20000\b/);
});

test("a syntax error late in a sliced file is placed in the file, not in its slice", async ({ page }) => {
  const before = Number((await page.locator("footer").textContent())?.match(/([\d,]+) quads/)?.[1]);
  const drawer = await importFile(page, "broken.nt", `${RING}<http://ex/broken\n`);
  const error = drawer.locator('[data-file-error="broken.nt"]');
  await expect(error).toContainText(/at byte \d+/);
  const offset = Number((await error.textContent())?.match(/at byte (\d+)/)?.[1]);
  expect(offset).toBeGreaterThan(RING.length);
  await expect(page.locator("footer")).toContainText(`${before} quads`);
});
