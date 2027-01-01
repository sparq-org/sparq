// The workbench's tools with data and answers that are rarely seen: triple terms, very many rows or
// windows, texts that differ only in their language, files with the same name, and mistakes in one
// file of several. Browser persona. gui.yml builds the bundles that these tools need.

import { readFile } from "node:fs/promises";

import {
  importDocument,
  importLens,
  lensNode,
  openLensTool,
  replaceStore,
  webExpect as expect,
  webTest as test,
} from "../support/index.ts";

type Page = import("@playwright/test").Page;

const EX = "http://example.org/";
const PREFIXES = `PREFIX ex: <${EX}>`;

const textFile = (name: string, text: string) => ({
  name,
  mimeType: "text/plain",
  buffer: Buffer.from(text),
});

test.describe("streaming tool", () => {
  /** Register `sparql` over windows of one tick. */
  async function register(page: Page, sparql: string) {
    await page.locator('[data-tool="streaming"]').click();
    await expect(page.locator('[data-rsp-status="ready"]')).toBeVisible();
    await page.locator("[data-rsp-config-sparql]").fill(sparql);
    await page.locator("[data-rsp-config-range]").fill("1");
    await page.locator("[data-rsp-config-step]").fill("1");
    await page.locator("[data-rsp-apply]").click();
    await expect(page.locator("[data-rsp-applied]")).toContainText("range=1, step=1");
  }

  async function push(page: Page, object: string, timestamp: number) {
    await page.locator("[data-rsp-push-s]").fill(`<${EX}alice>`);
    await page.locator("[data-rsp-push-p]").fill(`<${EX}says>`);
    await page.locator("[data-rsp-push-o]").fill(object);
    await page.locator("[data-rsp-push-ts]").fill(String(timestamp));
    await page.locator("[data-rsp-push-button]").click();
  }

  test("a window shows each kind of term as the Query tool does", async ({ page }) => {
    await register(page, `SELECT ?what WHERE { ?s <${EX}says> ?what }`);
    await push(page, `<<( <${EX}bob> <${EX}age> "42"@en )>>`, 0);
    await push(page, `"hello"@en`, 1);
    await push(page, `"last"`, 2);
    const cells = page.locator("[data-rsp-window-item] td");
    await expect(cells).toHaveCount(2);
    await expect(cells.filter({ hasText: "bob" })).toContainText(`"42"@en`);
    await expect(cells.filter({ hasText: "hello" })).toContainText("@en");
  });

  test("a long gap in time is one line, and only the latest windows are listed", async ({ page }) => {
    await register(page, `SELECT ?what WHERE { ?s <${EX}says> ?what }`);
    await push(page, `"first"`, 0);
    await push(page, `"after the gap"`, 5000);
    const windows = page.locator("[data-rsp-window-item]");
    await expect(windows).toHaveCount(2);
    await expect(windows.first()).toContainText('"first"');
    await expect(windows.last()).toHaveText("4,999 windows from 1 to 5000No results.");

    // A window that overlaps the next holds the same event, so none of these is empty.
    await page.locator("[data-rsp-config-range]").fill("150");
    await page.locator("[data-rsp-apply]").click();
    await expect(page.locator("[data-rsp-applied]")).toContainText("range=150, step=1");
    await push(page, `"again"`, 150);
    await push(page, `"last"`, 5000);
    await expect(windows).toHaveCount(100);
    await expect(page.locator("[data-rsp-windows-hidden]")).toHaveText(
      /^\d+ earlier windows are not shown\.$/,
    );
  });
});

test.describe("SHACL tool", () => {
  const SH = "@prefix sh: <http://www.w3.org/ns/shacl#> .\n@prefix ex: <http://example.org/> .\n";
  const shape = (name: string, path: string, more = "") =>
    `${SH}ex:${name} a sh:NodeShape ; sh:targetNode ex:alice ; sh:property _:p ${more}.
_:p sh:path ex:${path} ; sh:minCount 1 .`;

  test.beforeEach(async ({ page }) => {
    await replaceStore(page, PREFIXES, `ex:alice ex:name "Alice" .`);
    await page.locator('[data-tool="shacl"]').click();
    await page.locator("#shacl-shapes").fill("");
  });

  const validate = (page: Page) => page.getByRole("button", { name: "Validate live store" }).click();
  const report = (page: Page) => page.locator('[data-result-kind="shacl"]');

  test("each shape file keeps its own blank nodes", async ({ page }) => {
    await page
      .locator("[data-sources-file-input]")
      .setInputFiles([
        textFile("name.ttl", shape("NameShape", "name")),
        textFile("age.ttl", shape("AgeShape", "age")),
      ]);
    await expect(page.locator("[data-source-name]")).toHaveCount(2);
    await validate(page);
    // Alice has a name and no age. Were `_:p` one node, both shapes would ask for both.
    await expect(report(page)).toContainText("1 violation");
    await expect(report(page)).toContainText("example.org/age");
    await expect(report(page)).not.toContainText("example.org/name");
  });

  test("a file that is not taken, or has a mistake, is named", async ({ page }) => {
    const input = page.locator("[data-sources-file-input]");
    await input.setInputFiles([textFile("notes.txt", "Notes"), textFile("name.ttl", shape("N", "name"))]);
    await expect(page.locator("[data-source-name]")).toHaveText(["name.ttl"]);
    await expect(page.locator('[data-tab="shacl"] [data-rejected-files]')).toContainText(
      "notes.txt: unsupported file type",
    );
    await input.setInputFiles(textFile("broken.ttl", "ex:a ex:b ex:c ."));
    await expect(page.locator("[data-source-name]")).toHaveCount(2);
    await expect(page.locator('[data-tab="shacl"] [data-rejected-files]')).toHaveCount(0);
    await validate(page);
    await expect(page.locator('[data-tab="shacl"]')).toContainText("broken.ttl:");
  });

  test("only results of severity Violation are counted as violations", async ({ page }) => {
    const warning = `${SH}ex:W a sh:NodeShape ; sh:targetNode ex:alice ;
  sh:property [ sh:path ex:email ; sh:minCount 1 ; sh:severity sh:Warning ] .`;
    await page
      .locator("[data-sources-file-input]")
      .setInputFiles([textFile("age.ttl", shape("AgeShape", "age")), textFile("w.ttl", warning)]);
    await expect(page.locator("[data-source-name]")).toHaveCount(2);
    await validate(page);
    await expect(report(page)).toContainText("2 results, 1 violation");
  });
});

test("Inference tool: names the rule document with the mistake", async ({ page }) => {
  await page.locator('[data-tool="inference"]').click();
  const panel = page.locator('[data-tab="inference"]');
  await panel.locator('[data-inference-mode="n3"]').click();
  await page
    .locator("[data-n3-file-input]")
    .setInputFiles([
      textFile("good.n3", `{ ?s <${EX}a> ?o } => { ?s <${EX}b> ?o } .`),
      textFile("typo.n3", `{ ?s <${EX}a> ?o } => { ?s <${EX}c> ?o .`),
      textFile("rules.pdf", "no rules"),
    ]);
  await expect(panel.locator("[data-n3-rule-row]")).toHaveCount(2);
  await expect(panel.locator("[data-rejected-files]")).toContainText("rules.pdf: unsupported");
  const failure = panel.locator("[data-reasoning-failure]");
  await expect(failure).toHaveAttribute("data-reasoning-failure", "rules");
  await expect(failure).toContainText("The rule document “typo.n3” cannot be read");
  await expect(failure).not.toContainText("build:reason-wasm");

  await panel.locator("[data-n3-rule-row]", { hasText: "typo.n3" }).locator("[data-n3-rule-toggle]").click();
  await expect(failure).toHaveCount(0);
  await expect(panel.locator('[data-inference-status="ready"]')).toBeVisible();
});

test.describe("Server tool", () => {
  const server = (port: number) => `http://127.0.0.1:${port}/sparql`;

  /** A server that answers every query with `rows` numbers, once `ready` is. */
  async function serve(page: Page, port: number, rows: number, ready?: Promise<void>) {
    await page.route(`http://127.0.0.1:${port}/**`, async (route) => {
      if (route.request().method() !== "POST") return route.fulfill({ status: 200, body: "ok" });
      await ready;
      return route.fulfill({
        contentType: "application/sparql-results+json",
        body: JSON.stringify({
          head: { vars: ["n"] },
          results: {
            bindings: Array.from({ length: rows }, (_, i) => ({
              n: { type: "literal", value: `row ${i}` },
            })),
          },
        }),
      });
    });
  }

  async function connect(page: Page, port: number) {
    await page.locator("[data-server-url]").fill(server(port));
    await page.locator("[data-server-connect]").click();
  }

  test("a large answer has pages, and an empty one says so", async ({ page }) => {
    await serve(page, 7781, 20_000);
    await serve(page, 7782, 0);
    await page.locator('[data-tool="server"]').click();
    await connect(page, 7781);
    await page.locator("[data-server-run-query]").click();
    const table = page.locator("[data-server-result-table]");
    await expect(table).toContainText("of 20,000");
    expect(await table.locator("tbody tr").count()).toBeLessThan(1000);

    await page.getByRole("button", { name: "Disconnect" }).click();
    await connect(page, 7782);
    await page.locator("[data-server-run-query]").click();
    await expect(table).toContainText("0 rows");
  });

  test("an answer that comes after a disconnect is not shown as the next server's", async ({
    page,
  }) => {
    let answer = () => {};
    await serve(page, 7783, 3, new Promise((resolve) => (answer = resolve)));
    await serve(page, 7784, 1);
    await page.locator('[data-tool="server"]').click();
    await connect(page, 7783);
    await page.locator("[data-server-run-query]").click();
    await page.getByRole("button", { name: "Disconnect" }).click();
    await connect(page, 7784);
    const late = page.waitForResponse(server(7783));
    answer();
    await (await late).finished();
    // The new server has not been asked, so there is nothing to show until it is.
    await expect(page.locator("[data-server-run-query]")).toBeEnabled();
    await expect(page.locator("[data-server-result-table]")).toHaveCount(0);
    await page.locator("[data-server-run-query]").click();
    await expect(page.locator("[data-server-result-table] tbody tr")).toHaveCount(1);
  });
});

test("Full-text tool: says that there are more hits, and sets languages apart", async ({ page }) => {
  const many = Array.from({ length: 60 }, (_, i) => `ex:s${i} ex:label "common ${i}" .`).join("\n");
  await replaceStore(page, PREFIXES, `${many}\nex:a ex:label "rare", "rare"@en, "rare"@ar--rtl .`);
  await page.locator('[data-tool="full-text"]').click();
  const search = async (term: string) => {
    await page.locator("[data-text-search-input]").fill(term);
    await page.locator("[data-text-search-btn]").click();
  };
  const count = page.locator("[data-text-count]");
  await search("common");
  await expect(count).toHaveText("The best 50 results; there are more");
  await expect(page.locator("[data-text-hit]")).toHaveCount(50);
  await search("rare");
  await expect(count).toHaveText("3 results");
  await expect(page.locator("[data-text-hit]", { hasText: "@en" })).toHaveCount(1);
  await expect(page.locator("[data-text-hit]", { hasText: "@ar--rtl" })).toHaveCount(1);
  await search("nowhere");
  await page.locator("[data-text-search-input]").fill("typing on");
  await expect(page.locator("[data-text-results]")).toContainText("No results found for “nowhere”");
});

test("export: JSON-LD says which facts it cannot keep, TriG keeps them", async ({ page }) => {
  await replaceStore(
    page,
    PREFIXES,
    `ex:r <http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies> <<( ex:a ex:b ex:c )>> . ex:a ex:b ex:c .`,
  );
  const note = page.locator('[data-export-feedback="note"]');
  const save = async (format: string) => {
    await page.locator('[data-export-trigger="rail"]').click();
    const download = page.waitForEvent("download");
    await page.locator(`[data-export-format="${format}"]`).click();
    return readFile(await (await download).path(), "utf8");
  };
  await save("jsonld");
  await expect(note).toContainText("1 fact of this file");
  expect(await save("trig")).toContain("<<(");
  await expect(note).toHaveCount(0);
});

test("import: files with the same name are all imported", async ({ page }) => {
  await page.locator('[data-import-trigger="rail"]').click();
  const drawer = page.locator("[data-import-drawer]");
  await drawer.locator('[data-import-tab="file"]').click();
  await drawer
    .locator("[data-web-file-input]")
    .setInputFiles([
      textFile("index.ttl", `<${EX}one> <${EX}p> 1 .`),
      textFile("index.ttl", `<${EX}two> <${EX}p> 2 .`),
    ]);
  await expect(drawer.locator('[data-file-row="index.ttl"]')).toBeVisible();
  await expect(drawer.locator('[data-file-row="index.ttl (2)"]')).toBeVisible();
  await drawer.getByRole("button", { name: /^Import/ }).click();
  await expect(drawer.locator('[data-import-feedback="ok"]')).toContainText("2 files");
});

test("graph lens: the side panel shows the language, and empty text", async ({ page }) => {
  await openLensTool(page);
  await importDocument(page, `<${EX}a> <${EX}says> "chat"@fr, "" ; <${EX}knows> <${EX}b> .`);
  await importLens(page, {
    name: "Sayings",
    start: "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o FILTER(isIRI(?o)) }",
    expand: "CONSTRUCT { ?node ?p ?o } WHERE { ?node ?p ?o FILTER(isIRI(?o)) }",
    panel: `SELECT ?value WHERE { ?node <${EX}says> ?value } ORDER BY ?value`,
  });
  await page.getByRole("button", { name: "Start", exact: true }).click();
  await lensNode(page, `<${EX}a>`).click();
  const cells = page.locator("[data-lens-details] td");
  await expect(cells).toHaveText(["(empty text)", "chat@fr"]);
});
