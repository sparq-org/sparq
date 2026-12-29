// /surface/data-formats: every format must parse to the same graph, and a compressed upload must
// decode to the document it holds.
import { gzipSync } from "node:zlib";
import type { Page } from "@playwright/test";
import { gotoAppReady } from "./support";
import { expect, readRows, requiresBundle, test } from "./support/surface-demo";

requiresBundle("sparq_wasm_bg.wasm");

const EX = "http://example.org/";
const FOAF = "http://xmlns.com/foaf/0.1/";
const TYPE = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";

const aliceType = [`<${EX}alice>`, TYPE, `<${FOAF}Person>`];
const bobType = [`<${EX}bob>`, TYPE, `<${FOAF}Person>`];
const aliceName = [`<${EX}alice>`, `<${FOAF}name>`, '"Alice"'];
const aliceKnows = [`<${EX}alice>`, `<${FOAF}knows>`, `<${EX}bob>`];
const bobName = [`<${EX}bob>`, `<${FOAF}name>`, '"Bob"@en'];
const inDefault = (row: string[]) => [...row, "—"];
const inSocial = (row: string[]) => [...row, `<${EX}social>`];

const FORMATS = [
  { tab: /^Turtle/, rows: [aliceType, aliceName, aliceKnows, bobType, bobName] },
  { tab: /^N-Triples/, rows: [aliceType, aliceName, aliceKnows, bobName] },
  {
    tab: /^N-Quads/,
    rows: [aliceType, aliceName].map(inDefault).concat([aliceKnows, bobName].map(inSocial)),
  },
  {
    tab: /^TriG/,
    rows: [aliceType, bobType].map(inDefault).concat([aliceName, aliceKnows, bobName].map(inSocial)),
  },
  { tab: /^JSON-LD/, rows: [aliceType, aliceName, aliceKnows, bobType, bobName] },
];

const parse = (page: Page) => page.getByRole("button", { name: "Parse", exact: true });
const upload = (page: Page) => page.getByLabel(/^Compressed RDF archive/);

test.beforeEach(async ({ page }) => {
  await gotoAppReady(page, "surface/data-formats/");
  await expect(parse(page)).toBeEnabled();
});

test("each format parses to its exact triples, named graphs included", async ({ page }) => {
  for (const { tab, rows } of FORMATS) {
    await page.getByRole("tab", { name: tab }).click();
    await expect(page.getByRole("table")).toHaveCount(0);
    await parse(page).click();
    // The sample query sets no order.
    await expect.poll(async () => (await readRows(page.getByRole("table"))).sort()).toEqual(
      [...rows].sort(),
    );
  }
});

test("the gzip round trip parses the same number of triples", async ({ page }) => {
  await page.getByRole("button", { name: "gzip → decode → parse" }).click();
  await expect(page.getByText("5 triples", { exact: true })).toBeVisible();
});

test("a malformed document is reported and leaves no table", async ({ page }) => {
  await page.locator("#data-formats-input").fill("<http://ex/a> <http://ex/b> .");
  await parse(page).click();
  await expect(page.getByText("Turtle: invalid numeric literal at byte 28")).toBeVisible();
  await expect(page.getByRole("table")).toHaveCount(0);
});

// One uncompressed zstd block; a decoder needs no more to prove it was fetched and run.
function zstdFrame(document: Buffer): Buffer {
  const header = Buffer.alloc(3);
  header.writeUIntLE((document.length << 3) | 1, 0, 3);
  return Buffer.concat([
    Buffer.from([0x28, 0xb5, 0x2f, 0xfd, 0x20, document.length]),
    header,
    document,
  ]);
}

test("uploaded gzip and zstd files are decoded, named and parsed", async ({ page }) => {
  const document = Buffer.from('<urn:a> <urn:p> "1" .\n<urn:b> <urn:p> "2" .\n');
  for (const [name, buffer] of [
    ["two.nt.gz", gzipSync(document)],
    ["two.nt.zst", zstdFrame(document)],
  ] as const) {
    await upload(page).setInputFiles({ name, mimeType: "application/octet-stream", buffer });
    await expect(page.getByText(`${name} → parsed as ntriples`)).toBeVisible();
    await expect(page.getByText("2 triples", { exact: true })).toBeVisible();
  }

  await upload(page).setInputFiles({
    name: "plain.txt",
    mimeType: "text/plain",
    buffer: Buffer.from("not an archive"),
  });
  await expect(page.getByText(/not a recognised compressed archive/)).toBeVisible();
  await expect(page.getByText("2 triples", { exact: true })).toHaveCount(0);
});
