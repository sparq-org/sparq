import { VEC_QUERIES } from "../src/lib/vector";
import { checkDataset, liveExamples } from "./support/dataset-demo";
import { expect, expectRows, requiresBundle, test } from "./support/surface-demo";

requiresBundle("vectors/sparq_vectors_wasm_bg.wasm");
test.use({ serviceWorkers: "block" });

test("the vector bundle answers the samples, a new vector and a new seed", async ({ page }) => {
  const { demo, table } = await liveExamples(page, "vector", VEC_QUERIES);
  const neighbours = demo.locator("[data-vec-neighbours]");
  await expectRows(neighbours, [
    ["bolt2", "0.8763"], ["blake", "0.1201"], ["powell", "-0.0220"], ["coubertin", "-0.0878"],
  ]);
  await demo.getByLabel("Starting label").selectOption({ label: "Usain Bolt Junior" });
  await expect(neighbours.locator("tbody tr").first().locator("td").first()).toHaveText("bolt");
  const editor = demo.getByRole("textbox");
  const edited = VEC_QUERIES[0].sparql.replace('"1,0"', '"0,1"');
  await editor.fill(edited);
  await expect(table).toHaveCount(0);
  await editor.press("Control+Enter");
  await expectRows(table, [["<http://ex/b>"], ["<http://ex/e>"]]);
  for (const q of [VEC_QUERIES[0], VEC_QUERIES[3]]) {
    await demo.getByRole("button", { name: q.caption, exact: true }).click();
  }
  await expect(editor).toHaveValue(edited);
});

test("vector queries recover from errors and fit on a phone", async ({ page }) => {
  await checkDataset(page, "vector");
});
