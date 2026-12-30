import type { Page } from "@playwright/test";
import { checkPanel } from "./dataset-tools.ts";
import { expect, replaceStore } from "./index.ts";

async function open(page: Page) {
  await page.locator('[data-tool="mpc"]').click();
  const panel = page.locator('[data-tool-panel="mpc"]');
  return {
    panel, answer: panel.locator("[data-mpc-answer]"), run: panel.getByRole("button", { name: "Work it out together" }),
    question: panel.getByLabel("Question (a sum or count)", { exact: true }),
  };
}

/** The sample: two employers and a housing office. */
export async function mpcJourney(page: Page) {
  const { panel, answer, run, question } = await open(page);
  await expect(panel).toContainText("Research track, not audited");
  await expect(panel).toContainText("no named graphs yet");
  await panel.getByRole("button", { name: "Add sample data" }).click();
  await expect(panel.getByRole("checkbox", { checked: true })).toHaveCount(3);
  await expect(panel.getByRole("button", { name: "Add sample data" })).toHaveCount(0);

  await run.click();
  await expect(answer).toHaveText("The answer is yes.");
  await expect(panel.locator("[data-mpc-check]")).toContainText("gives the same answer");
  const received = panel.getByRole("table", { name: "Received by the computing parties" });
  await expect(received.getByRole("row")).toHaveCount(10);
  const first = await received.innerText();
  await checkPanel(page, "mpc");
  await run.click();
  await expect(received).toBeVisible();
  expect(await received.innerText()).not.toBe(first);

  // Without the hospital the flat earns less than the limit.
  await panel.getByRole("checkbox", { name: /hospital/ }).uncheck();
  await expect(answer).toHaveCount(0);
  await run.click();
  await expect(answer).toHaveText("The answer is no.");
  await panel.getByRole("checkbox", { name: /hospital/ }).check();

  await panel.getByRole("button", { name: "Pay per sector" }).click();
  await question.press("Control+Enter");
  await expect(answer).toHaveText("The answer has 2 rows.");
  const table = panel.getByRole("table", { name: "Joint answer" });
  await expect(table.getByRole("row", { name: /Food/ })).toContainText('"58000"');
  await expect(table.getByRole("row", { name: /Health/ })).toContainText('"50000"');

  await question.fill("SELECT ?s WHERE { ?s ?p ?o }");
  await run.click();
  await expect(panel.getByRole("alert")).toContainText("not one sum or count");
}

/** Named graphs that were already there. */
export async function mpcOwnData(page: Page) {
  await replaceStore(page, "", `GRAPH <urn:shop> { <urn:a> <urn:buys> 3 . <urn:b> <urn:buys> 4 }
    GRAPH <urn:club> { <urn:a> <urn:member> <urn:club> } GRAPH <urn:other> { <urn:x> <urn:p> <urn:y> }`);
  const { panel, answer, run, question } = await open(page);
  await expect(panel.getByRole("checkbox", { checked: true })).toHaveCount(3);
  await question.fill(`SELECT (SUM(?n) AS ?total) WHERE {
    GRAPH ?s { ?who <urn:buys> ?n } GRAPH ?c { ?who <urn:member> <urn:club> } }`);
  await run.click();
  await expect(answer).toHaveText("The answer has 1 row.");
  await expect(panel.getByRole("table", { name: "Joint answer" })).toContainText('"3"');
  for (const box of await panel.getByRole("checkbox").all()) await box.uncheck();
  await run.click();
  await expect(panel.getByRole("alert")).toHaveText("Choose at least one graph.");
}
