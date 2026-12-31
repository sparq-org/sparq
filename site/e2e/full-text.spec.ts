// Full-text search on /capabilities: the bundle must return the matching literals in BM25 order.
import type { Locator } from "@playwright/test";
import {
  expect,
  holdEngine,
  openDemo,
  readRows,
  requiresBundle,
  settled,
  test,
} from "./support/surface-demo";

requiresBundle("text/sparq_text_wasm_bg.wasm");

/** Run one example and read its rows as [subject, score?]. */
async function search(demo: Locator, example?: string): Promise<[string, number][]> {
  if (example) await demo.getByRole("button", { name: example, exact: true }).click();
  await demo.getByRole("button", { name: "Search", exact: true }).click();
  await expect(demo.getByTestId("text-index-stats")).toBeVisible();
  return (await readRows(demo.getByTestId("text-results"))).map(([subject, , score]) => [
    subject,
    Number(score?.match(/^"([^"]+)"/)?.[1]),
  ]);
}

/** BM25 (k1 = 1.2, b = 0.75) over the five-literal, 30-token corpus, for terms seen once. */
function bm25(length: number, ...documentFrequencies: number[]): number {
  return documentFrequencies.reduce((sum, df) => {
    const idf = Math.log(1 + (5 - df + 0.5) / (df + 0.5));
    return sum + (idf * 2.2) / (1 + 1.2 * (0.25 + (0.75 * length) / 6));
  }, 0);
}

function expectHits(actual: [string, number][], expected: [string, number][]): void {
  expect(actual.map(([subject]) => subject)).toEqual(expected.map(([subject]) => subject));
  actual.forEach(([, score], i) => expect(score).toBeCloseTo(expected[i][1], 4));
}

test("matches needs every token and ranks the shorter literal first", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  expectHits(await search(demo), [
    ["<http://ex/b>", bm25(4, 3, 2)],
    ["<http://ex/a>", bm25(9, 3, 2)],
  ]);
  await expect(demo.getByTestId("text-index-stats")).toContainText("5 indexed literals");
  await expect(demo.getByTestId("text-index-stats")).toContainText("positions on");
});

test("matchesAny needs only one token", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  expectHits(await search(demo, "matchesAny (OR)"), [
    ["<http://ex/a>", bm25(9, 2, 2)],
    ["<http://ex/b>", bm25(4, 2)],
    ["<http://ex/c>", bm25(5, 2)],
  ]);
});

test("a prefix token also matches longer words", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  const hits = await search(demo, "Prefix token (fox*)");
  expect(hits.map(([subject]) => subject).sort()).toEqual([
    "<http://ex/a>",
    "<http://ex/b>",
    "<http://ex/d>",
  ]);
});

test("phrase needs adjacent tokens, and near scores the gap between them", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  const phrase = await search(demo, "Phrase (adjacent, in order)");
  expect(phrase.map(([subject]) => subject)).toEqual(["<http://ex/a>"]);

  const near = await search(demo, "Proximity (near + slop)");
  expect(near.sort()).toEqual([
    ["<http://ex/a>", 0.5],
    ["<http://ex/b>", 0.5],
  ]);
});

test("an edited corpus is indexed again, and a bad query is reported", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  await demo.locator("#text-corpus").fill('<http://ex/new> <http://ex/comment> "quick fox" .');
  const hits = await search(demo);
  expect(hits.map(([subject]) => subject)).toEqual(["<http://ex/new>"]);

  await demo.locator("#text-query").fill("SELECT nonsense");
  await demo.getByRole("button", { name: "Search", exact: true }).click();
  await expect(demo.locator("pre")).toContainText(/pars|expected/i);
  await expect(demo.getByTestId("text-results")).toHaveCount(0);
});

test("an ASK query shows its answer", async ({ page }) => {
  const demo = await openDemo(page, "full-text");
  const ask = async (token: string) => {
    await demo
      .locator("#text-query")
      .fill(`PREFIX text: <http://sparq.dev/text#> ASK { ?o text:matches "${token}" }`);
    await demo.getByRole("button", { name: "Search", exact: true }).click();
  };
  await ask("fox");
  await expect(demo.getByTestId("text-ask-result")).toHaveText("true");
  await ask("unicorn");
  await expect(demo.getByTestId("text-ask-result")).toHaveText("false");
});

test.describe("while the engine still loads", () => {
  // The service worker would fetch the engine out of reach of the test.
  test.use({ serviceWorkers: "block" });

  test("an answer that arrives after another example was chosen is not shown", async ({ page }) => {
    const release = await holdEngine(page);
    const demo = await openDemo(page, "full-text");
    await demo.getByRole("button", { name: "Search", exact: true }).click();
    await demo.getByRole("button", { name: "matchesAny (OR)", exact: true }).click();
    release();
    await expect(demo.getByText("Engine ready")).toBeVisible();
    await settled(page);
    await expect(demo.getByTestId("text-index-stats")).toHaveCount(0);
  });
});
