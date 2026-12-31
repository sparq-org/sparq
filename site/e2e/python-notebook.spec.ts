// The notebook on /surface/python, with the real Python in the browser: the example gives its
// recorded outputs, a SPARQL cell asks an endpoint, and a cell can be stopped.
import { existsSync, readFileSync } from "node:fs";
import { createServer, type IncomingHttpHeaders } from "node:http";
import type { AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";
import type { Page } from "@playwright/test";

import { readNotebook } from "../src/lib/notebook";
import { gotoAppReady } from "./support/app-ready";
import { expect, test } from "./support/fixtures";

const file = (path: string) => fileURLToPath(new URL(path, import.meta.url));
test.skip(!existsSync(file("../public/python/manifest.json")), "Python is not built (npm run build:python-wheel in js/)");
test.use({ serviceWorkers: "block" });

const EXAMPLE = readFileSync(file("../../crates/sparq-py/examples/rivers.ipynb"), "utf8");

const open = async (page: Page) => {
  await gotoAppReady(page, "surface/python/");
  return page.getByRole("region", { name: "Notebook" });
};

/** Runs `source`, which has to say something, in a new cell and returns the cell's output. */
const runCell = async (page: Page, source: string) => {
  const notebook = page.getByRole("region", { name: "Notebook" });
  await notebook.getByRole("button", { name: "Add a cell" }).click();
  const cell = notebook.locator("[data-cell]").last();
  await cell.getByRole("textbox").fill(source);
  await cell.getByRole("textbox").press("Control+Enter");
  const output = cell.getByRole("group");
  await expect(output).toBeVisible({ timeout: 60_000 });
  return output;
};

test("the example gives its recorded outputs, and Python loads only for that", async ({ page, hermetic }) => {
  const loaded: string[] = [];
  page.on("request", (request) => {
    if (request.url().includes("/python/pyodide-")) loaded.push(request.url());
  });
  const notebook = await open(page);
  const rivers = notebook.getByRole("table", { name: "3 solutions" }).getByRole("row");
  const rows = ["?name ?km", "Moselle 544 ^^xsd:integer", "Main 525 ^^xsd:integer", "Saar 246 ^^xsd:integer"];
  await expect(rivers).toHaveText(rows.map((row) => row.replaceAll(" ", "")));
  expect(loaded).toEqual([]);

  await notebook.getByRole("button", { name: "Run all" }).click();
  await expect(rivers).toHaveCount(0); // the recorded ones are gone
  await expect(notebook).toHaveAttribute("data-python", "ready", { timeout: 60_000 });
  await expect(rivers).toHaveText(rows.map((row) => row.replaceAll(" ", "")));
  expect(loaded).not.toEqual([]);

  const download = page.waitForEvent("download");
  await notebook.getByRole("button", { name: "Download notebook" }).click();
  const saved = readFileSync(await (await download).path(), "utf8");
  expect(readNotebook(saved)).toEqual(readNotebook(EXAMPLE));
  expect(hermetic.externalRequests).toEqual([]);
});

test("a SPARQL cell asks an endpoint, and says why one did not answer", async ({ page }) => {
  const asked: { headers: IncomingHttpHeaders; body: string }[] = [];
  const allowed = { "access-control-allow-origin": "*", "access-control-allow-headers": "authorization" };
  const endpoint = createServer(async (request, response) => {
    let body = "";
    for await (const part of request) body += part;
    if (request.method === "OPTIONS") return response.writeHead(204, allowed).end();
    switch (request.url) {
      case "/sparql":
        asked.push({ headers: request.headers, body });
        return response
          .writeHead(200, { ...allowed, "content-type": "application/sparql-results+json" })
          .end('{"head":{"vars":["name"]},"results":{"bindings":[{"name":{"type":"literal","value":"Zürich","xml:lang":"de"}}]}}');
      case "/moved":
        return response.writeHead(307, { ...allowed, location: "/sparql" }).end();
      case "/broken":
        return response.writeHead(400, { ...allowed, "content-type": "text/plain" }).end("line 1: no such prefix");
      case "/closed":
        return response.writeHead(200, { "content-type": "application/sparql-results+json" }).end("{}");
      // Nothing for any other address, such as /slow.
    }
  });
  await new Promise<void>((done) => endpoint.listen(0, "127.0.0.1", done));
  try {
    const url = `http://127.0.0.1:${(endpoint.address() as AddressInfo).port}`;
    await open(page);
    await runCell(page, "%load_ext sparq\npass_word = 'open-sesame'\nprint('ready')");
    const query = "SELECT ?name { ?city ?p ?name }";

    const answer = await runCell(page, `%%sparq --token pass_word ${url}/sparql\n${query}`);
    await expect(answer.getByRole("row")).toHaveText(["?name", "Zürich@de"]);
    expect(new URLSearchParams(asked[0].body).get("query")).toBe(query);
    expect(asked[0].headers).toMatchObject({
      accept: expect.stringContaining("application/sparql-results+json"),
      authorization: "Bearer open-sesame",
      "content-type": "application/x-www-form-urlencoded",
    });

    await expect(await runCell(page, `%%sparq ${url}/moved\n${query}`)).toHaveText(
      `UsageError: ${url}/moved moved to ${url}/sparql`,
    );
    await expect(await runCell(page, `%%sparq ${url}/broken\n${query}`)).toHaveText(
      `UsageError: ${url}/broken answered HTTP 400 Bad Request: line 1: no such prefix`,
    );
    await expect(await runCell(page, `%%sparq ${url}/closed\n${query}`)).toContainText("(CORS)");
    await expect(await runCell(page, `%%sparq --timeout 1 ${url}/slow\n${query}`)).toHaveText(
      `UsageError: cannot reach ${url}/slow: timed out`,
    );
  } finally {
    endpoint.closeAllConnections();
    endpoint.close();
  }
});

test("a cell can fail or be stopped, and Python goes on with the visitor's own file", async ({ page }) => {
  const notebook = await open(page);
  const cells = notebook.locator("[data-cell]");
  const first = cells.first().getByRole("textbox");
  await first.fill("1 / 0");
  await notebook.getByRole("button", { name: "Run all" }).click();
  await expect(cells.first().getByRole("group")).toContainText('File "cell 1", line 1', { timeout: 60_000 });
  await expect(cells.first().getByRole("group")).toContainText("ZeroDivisionError: division by zero");
  await expect(notebook).toHaveAttribute("data-python", "ready");
  await expect(cells.nth(1).getByRole("group")).toHaveCount(0); // the cells after it did not run

  await first.fill("while True: pass");
  await first.press("Shift+Enter");
  await expect(cells.nth(1).getByRole("textbox")).toBeFocused();
  await expect(notebook).toHaveAttribute("data-python", "running");
  await notebook.getByRole("button", { name: "Stop" }).click();
  await expect(notebook.getByRole("status")).toHaveText("Python has stopped, and its variables are gone.");

  await notebook.getByLabel("Add a file").setInputFiles({
    name: "cities.nt",
    mimeType: "application/n-triples",
    buffer: Buffer.from('<http://ex/a> <http://ex/name> "Aachen" .\n<http://ex/b> <http://ex/name> "Bonn" .\n'),
  });
  await expect(notebook.getByRole("status")).toHaveText('Added. Load it with sparq.Graph.load("cities.nt")', { timeout: 60_000 });
  await expect(await runCell(page, 'import sparq\nlen(sparq.Graph.load("cities.nt"))')).toHaveText("2");
});
