// Reading an imported source again, in the browser persona: a file from disk (File System Access
// API), or a URL. And dropping files on the workbench, next to those picked in the drawer.
//
// The "disk" is the origin-private file system: its handles are the real thing, can be kept in
// IndexedDB and survive a reload, and need no dialog. Only what would open a dialog is stubbed.
import { webTest as test, webExpect as expect, waitForEngineReady } from "../support/index.ts";

type Page = import("@playwright/test").Page;

const PREFIX = "@prefix ex: <http://example.org/disk#> .\n";

/** Create or overwrite a file on the "disk". */
const write = (page: Page, name: string, text: string, { gzip = false } = {}) =>
  page.evaluate(
    async ({ name, text, gzip }) => {
      const directory = await navigator.storage.getDirectory();
      const file = await (await directory.getFileHandle(name, { create: true })).createWritable();
      const body = new Blob([text]).stream();
      await (gzip ? body.pipeThrough(new CompressionStream("gzip")) : body).pipeTo(file);
    },
    { name, text, gzip },
  );

/** Browse for `names` in the Import drawer: the stubbed picker selects them. */
async function browse(page: Page, names: string[]) {
  await page.evaluate((names) => {
    (window as unknown as { showOpenFilePicker: unknown }).showOpenFilePicker = async () => {
      const directory = await navigator.storage.getDirectory();
      return Promise.all(names.map((name) => directory.getFileHandle(name)));
    };
  }, names);
  const drawer = await openFileTab(page);
  await drawer.getByRole("button", { name: "Browse files…" }).click();
  for (const name of names) await expect(drawer.locator(`[data-file-row="${name}"]`)).toBeVisible();
  await drawer.getByRole("button", { name: /^Import \(/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await closeDrawer(page);
}

async function openFileTab(page: Page) {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="file"]').click();
  return drawer;
}

async function closeDrawer(page: Page) {
  await page.getByRole("button", { name: "Close import drawer" }).click();
  await expect(page.locator("[data-import-drawer]")).toHaveCount(0);
}

const row = (page: Page, name: string) => page.locator(`[data-import-source="${name}"]`);
const rereadButton = (page: Page, name: string) =>
  page.getByRole("button", { name: `Re-read ${name} from disk` });

async function reread(page: Page, name: string, outcome: "ok" | "error", message: string | RegExp) {
  await rereadButton(page, name).click();
  await expect(row(page, name).locator(`[data-source-outcome="${outcome}"]`)).toHaveText(message);
  await expect(rereadButton(page, name)).toBeFocused();
}

/** The names of everything in the files' namespace. */
async function expectNames(page: Page, names: string[]) {
  await page
    .locator("#repl-query")
    .fill(
      `${PREFIX.replace("@prefix", "PREFIX").replace(" .", "")}` +
        'SELECT (GROUP_CONCAT(?name; separator=" ") AS ?names) { SELECT ?name { ?s ex:name ?name } ORDER BY ?name }',
    );
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  await expect(page.locator('[data-result-kind="select"] td').first()).toHaveText(`"${names.join(" ")}"`);
}

const storeSize = async (page: Page) =>
  (await page.locator("footer").textContent())?.match(/([\d,]+) quads/)?.[1];

async function reload(page: Page) {
  await page.reload();
  await waitForEngineReady(page);
}

test("a picked file is read again after a reload, and only its own data is replaced", async ({
  page,
}) => {
  const sample = await storeSize(page);
  // The unnamed node gets a generated label, which must not make an unchanged file look changed.
  await write(page, "a.ttl", `${PREFIX}[] ex:name "Ann" . ex:b ex:name "Bob" .`);
  await write(page, "b.ttl", `${PREFIX}ex:c ex:name "Cy" . ex:b ex:name "Bob" .`);
  await browse(page, ["a.ttl", "b.ttl"]);
  await reload(page);
  await expectNames(page, ["Ann", "Bob", "Cy"]);

  await reread(page, "a.ttl", "ok", "Read again: no changes.");

  // Bob is in both files, so taking him out of one leaves him in the store.
  await write(page, "a.ttl", `${PREFIX}ex:d ex:name "Dee" .`);
  await reread(page, "a.ttl", "ok", "Read again: 1 added, 1 removed.");
  await expectNames(page, ["Bob", "Cy", "Dee"]);

  // The snapshot was saved, and is what the next visit starts from, whatever the disk says.
  await write(page, "a.ttl", PREFIX);
  await reload(page);
  await expectNames(page, ["Bob", "Cy", "Dee"]);
  await write(page, "b.ttl", PREFIX);
  await reread(page, "a.ttl", "ok", "Read again: 0 added, 1 removed.");
  await reread(page, "b.ttl", "ok", "Read again: 0 added, 1 removed.");
  // Bob belonged to the first file until the second supplied him too: he stays. So does the sample.
  await expectNames(page, ["Bob"]);
  expect(Number(await storeSize(page))).toBe(Number(sample) + 1);
});

/** Drop the file `name` on the workbench, outside the drawer. */
const drop = (page: Page, name: string) =>
  page.evaluate(async (name) => {
    const handle = await (await navigator.storage.getDirectory()).getFileHandle(name);
    const transfer = new DataTransfer();
    transfer.items.add(await handle.getFile());
    // A drag made by a script has no file on disk behind it.
    Object.assign(DataTransferItem.prototype, { getAsFileSystemHandle: async () => handle });
    const target = document.querySelector("main") ?? document.body;
    for (const type of ["dragover", "drop"]) {
      const event = new DragEvent(type, { dataTransfer: transfer, bubbles: true, cancelable: true });
      target.dispatchEvent(event);
      if (!event.defaultPrevented) throw new Error(`${type} was left to the browser`);
    }
  }, name);

test("a compressed file dropped on the workbench is imported, listed and read again", async ({
  page,
}) => {
  await write(page, "d.ttl.gz", `${PREFIX}ex:a ex:name "Ann" .`, { gzip: true });
  await drop(page, "d.ttl.gz");
  const drawer = page.locator("[data-import-drawer]");
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await expect(drawer.locator('[data-file-row="d.ttl.gz"]')).toContainText("1 quad imported");
  await closeDrawer(page);

  await write(page, "d.ttl.gz", `${PREFIX}ex:a ex:name "Bea" .`, { gzip: true });
  await reread(page, "d.ttl.gz", "ok", "Read again: 1 added, 1 removed.");
  await expectNames(page, ["Bea"]);
});

test("a re-read that fails says why and keeps the data", async ({ page }) => {
  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Ann" .`);
  await browse(page, ["a.ttl"]);

  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Bea" . ex:a <broken`);
  await reread(page, "a.ttl", "error", /^Nothing was changed: .*byte \d+/);

  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Bea" .`);
  await page.evaluate(() => {
    const prototype = FileSystemHandle.prototype as unknown as Record<string, unknown>;
    prototype.queryPermission = async () => "prompt";
    prototype.requestPermission = async () => "denied";
  });
  await reread(page, "a.ttl", "error", /not given permission/);

  await page.evaluate(() => {
    const prototype = FileSystemHandle.prototype as unknown as Record<string, unknown>;
    prototype.requestPermission = async () => "granted";
  });
  await reread(page, "a.ttl", "ok", "Read again: 1 added, 1 removed.");

  await page.evaluate(async () => (await navigator.storage.getDirectory()).removeEntry("a.ttl"));
  await reread(page, "a.ttl", "error", /no longer there/);
  await expectNames(page, ["Bea"]);
});

/** How many files this browser still has access to. */
const rememberedFiles = (page: Page) =>
  page.evaluate(
    () =>
      new Promise<number>((resolve, reject) => {
        const opening = indexedDB.open("sparq-local-files");
        opening.onerror = () => reject(opening.error);
        opening.onsuccess = () => {
          const database = opening.result;
          const count = database.transaction("files").objectStore("files").count();
          count.onsuccess = () => {
            database.close();
            resolve(count.result);
          };
        };
      }),
  );

test("access to a file ends with a click, or with its workspace", async ({ page }) => {
  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Ann" .`);
  await write(page, "b.ttl", `${PREFIX}ex:b ex:name "Bob" .`);
  await browse(page, ["a.ttl", "b.ttl"]);
  expect(await rememberedFiles(page)).toBe(2);

  await page.getByRole("button", { name: "Forget the file a.ttl" }).click();
  await expect(rereadButton(page, "a.ttl")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "Imports" })).toBeFocused();
  await expect(row(page, "a.ttl")).toBeVisible();
  await expect.poll(() => rememberedFiles(page)).toBe(1);
  await expectNames(page, ["Ann", "Bob"]);

  await page.locator("[data-workspace-trigger]").click();
  await page.locator("[data-workspace-delete]").click();
  await page.locator("[data-workspace-delete-confirm]").click();
  await expect.poll(() => rememberedFiles(page)).toBe(0);
});

test("without the API, picking works as before and no re-read is offered", async ({ page }) => {
  await page.evaluate(() => {
    delete (window as unknown as { showOpenFilePicker?: unknown }).showOpenFilePicker;
  });
  const drawer = await openFileTab(page);
  const choosing = page.waitForEvent("filechooser");
  await drawer.getByRole("button", { name: "Browse files…" }).click();
  await (await choosing).setFiles({
    name: "a.ttl",
    mimeType: "text/turtle",
    buffer: Buffer.from(`${PREFIX}ex:a ex:name "Ann" .`),
  });
  await drawer.getByRole("button", { name: /^Import \(/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await closeDrawer(page);
  await expect(row(page, "a.ttl")).toBeVisible();
  await expect(rereadButton(page, "a.ttl")).toHaveCount(0);
});

test("unnamed nodes imported on two visits stay two nodes", async ({ page }) => {
  for (const name of ["Ann", "Bob"]) {
    // The parser numbers unnamed nodes from the start again on every visit.
    await reload(page);
    const drawer = await openFileTab(page);
    await drawer.locator("[data-web-file-input]").setInputFiles({
      name: `${name}.ttl`,
      mimeType: "text/turtle",
      buffer: Buffer.from(`${PREFIX}[] ex:name "${name}" .`),
    });
    await drawer.getByRole("button", { name: /^Import \(/ }).click();
    await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
    await closeDrawer(page);
  }
  await page
    .locator("#repl-query")
    .fill("ASK { ?s <http://example.org/disk#name> 'Ann', 'Bob' }");
  await page.getByRole("button", { name: "Run query", exact: true }).click();
  await expect(page.locator('[data-result-kind="ask"]')).toContainText("false");
});

const pick = (page: Page, name: string, text: string) =>
  page
    .locator("[data-import-drawer] [data-web-file-input]")
    .setInputFiles({ name, mimeType: "text/turtle", buffer: Buffer.from(text) });

test("files waiting in the drawer survive a drop outside it, and are not imported by it", async ({
  page,
}) => {
  const drawer = await openFileTab(page);
  await pick(page, "picked.ttl", `${PREFIX}ex:a ex:name "Ann" .`);
  await expect(drawer.locator('[data-file-row="picked.ttl"]')).toBeVisible();
  await write(page, "dropped.ttl", `${PREFIX}ex:b ex:name "Bob" .`);
  await drop(page, "dropped.ttl");
  await expect(drawer.locator('[data-file-row="dropped.ttl"]')).toContainText("1 quad imported");
  await expect(drawer.locator('[data-file-row="picked.ttl"]')).not.toContainText("imported");

  await drawer.getByRole("button", { name: /^Import \(/ }).click();
  await expect(drawer.locator('[data-file-row="picked.ttl"]')).toContainText("1 quad imported");
  await expect(drawer.locator('[data-file-row="dropped.ttl"]')).toContainText("1 quad imported");
  await expect(drawer.locator('[data-import-feedback="ok"]')).toContainText("Imported 1 file ");
  await closeDrawer(page);
  await expectNames(page, ["Ann", "Bob"]);
});

/** Hold every sliced parse from now on where it hands the thread back, until `releaseParses`. */
const holdParses = (page: Page) =>
  page.evaluate(() => {
    const Original = window.MessageChannel;
    const held: (() => void)[] = [];
    window.MessageChannel = class {
      port1 = { onmessage: () => {}, close: () => {} };
      port2 = { postMessage: () => held.push(() => this.port1.onmessage()) };
    } as unknown as typeof MessageChannel;
    (window as unknown as { releaseParses: () => void }).releaseParses = () => {
      window.MessageChannel = Original;
      for (const resume of held) resume();
    };
  });
const releaseParses = (page: Page) =>
  page.evaluate(() => (window as unknown as { releaseParses: () => void }).releaseParses());

test("a drop during an import joins the list and waits for its turn", async ({ page }) => {
  const drawer = await openFileTab(page);
  await pick(page, "first.nt", '<http://e/a> <http://example.org/disk#name> "Ann" .');
  await holdParses(page);
  await drawer.getByRole("button", { name: /^Import \(/ }).click();
  await write(page, "second.ttl", `${PREFIX}ex:b ex:name "Bob" .`);
  await drop(page, "second.ttl");
  await expect(drawer.locator('[data-file-row="second.ttl"]')).toBeVisible();
  await expect(drawer.locator('[data-file-row="first.nt"]')).toBeVisible();
  await expect(drawer.getByRole("button", { name: "Importing…" })).toBeDisabled();

  await releaseParses(page);
  for (const name of ["first.nt", "second.ttl"]) {
    await expect(drawer.locator(`[data-file-row="${name}"]`)).toContainText("1 quad imported");
  }
  await expect(drawer.getByRole("button", { name: /^Import \(/ })).toBeEnabled();
});

test("permission to read a file is asked for at once, not after a running import", async ({
  page,
}) => {
  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Ann" .`);
  await browse(page, ["a.ttl"]);
  const drawer = await openFileTab(page);
  await pick(page, "long.nt", '<http://e/b> <http://example.org/disk#name> "Bob" .');
  await holdParses(page);
  await drawer.getByRole("button", { name: /^Import \(/ }).click();
  await closeDrawer(page);
  await expect(page.locator("footer [data-ingest-meter]")).toBeVisible();

  await page.evaluate(() => {
    const prototype = FileSystemHandle.prototype as unknown as Record<string, unknown>;
    prototype.queryPermission = async () => "prompt";
    prototype.requestPermission = async () => {
      document.title = "asked";
      return "granted";
    };
  });
  await rereadButton(page, "a.ttl").click();
  await expect(page).toHaveTitle("asked");
  await expect(page.locator("footer [data-ingest-meter]")).toBeVisible();
  await releaseParses(page);
  await expect(row(page, "a.ttl").locator('[data-source-outcome="ok"]')).toHaveText(
    "Read again: no changes.",
  );
});

test("an unchanged JSON-LD file with many unnamed nodes is recognised as unchanged", async ({
  page,
}) => {
  // Enough nodes that some of their random labels come out shorter than the others.
  const people = Array.from({ length: 200 }, (_, n) => ({ n, knows: { m: n } }));
  await write(
    page,
    "a.jsonld",
    JSON.stringify({ "@context": { "@vocab": "http://example.org/disk#" }, "@graph": people }),
  );
  await browse(page, ["a.jsonld"]);
  await reread(page, "a.jsonld", "ok", "Read again: no changes.");
});

test("a re-read whose data could not be saved can be repeated on the next visit", async ({
  page,
}) => {
  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Ann" .`);
  await browse(page, ["a.ttl"]);
  await page.evaluate(() => {
    Storage.prototype.setItem = () => {
      throw new DOMException("full", "QuotaExceededError");
    };
  });
  await write(page, "a.ttl", `${PREFIX}ex:a ex:name "Bea" .`);
  await reread(page, "a.ttl", "ok", "Read again: 1 added, 1 removed.");
  await expect(page.locator("[data-workspace-save-error]")).toBeVisible();

  await reload(page);
  await expectNames(page, ["Ann"]);
  await reread(page, "a.ttl", "ok", "Read again: 1 added, 1 removed.");
  await expectNames(page, ["Bea"]);
});

test("re-fetching an unchanged N-Quads dump adds nothing, whatever its labels look like", async ({
  page,
}) => {
  const node = `_:${"ab12".repeat(8)}`;
  await page.evaluate((body) => {
    const fetchForReal = window.fetch;
    window.fetch = (input, init) =>
      String(input).endsWith("/dump.nq")
        ? Promise.resolve(new Response(body, { headers: { "content-type": "application/n-quads" } }))
        : fetchForReal(input, init);
  }, `${node} <http://e/p> "x" .\n${node} <http://e/q> "y" .\n`);
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="url"]').click();
  await drawer.locator('input[type="url"]').fill("http://localhost/dump.nq");
  await drawer.getByRole("button", { name: /^Import/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
  await closeDrawer(page);
  const size = await storeSize(page);

  // Nothing on the page tells that a re-fetch without changes has begun, so wait for its parse.
  await page.evaluate(() => {
    window.MessageChannel = class extends MessageChannel {
      constructor() {
        super();
        document.title = "parsing";
      }
    };
  });
  const button = page.getByRole("button", { name: "Re-fetch dump.nq" });
  await button.click();
  await expect(page).toHaveTitle("parsing");
  await expect(button).toBeEnabled();
  expect(await storeSize(page)).toBe(size);
});
