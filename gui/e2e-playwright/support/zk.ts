import type { Page } from "@playwright/test";
import { checkPanel } from "./dataset-tools.ts";
import { expect, replaceStore } from "./index.ts";

/** The sample graph a new workspace starts with answers the first example question. */
export async function zkJourney(page: Page) {
  await page.locator('[data-tool="zk"]').click();
  const panel = page.locator('[data-tool-panel="zk"]');
  await expect(panel).toContainText("Research track, not audited");
  const run = panel.getByRole("button", { name: "Prove and check" });
  const answer = panel.locator("[data-zk-answer]");
  const refusal = panel.locator("[data-zk-refusal]");
  await run.click();
  await expect(answer).toHaveText("Proved: the answer is yes.");
  await expect(panel.getByRole("table", { name: "Signed facts" })).toContainText('"Alice"');
  await panel.getByText("Everything that was sent").click();
  const sent = panel.locator("[data-zk-sent]");
  await expect(sent).toContainText('"boolean": true');
  await expect(sent).not.toContainText(/alice/i);
  await checkPanel(page, "zk");

  await panel.getByRole("button", { name: "Alter the proof" }).click();
  await expect(refusal).toContainText("Refused (Proof)");
  await panel.getByRole("button", { name: "Send it again" }).click();
  await expect(refusal).toContainText("Refused (Replay)");

  await panel.getByRole("button", { name: "People per city" }).click();
  await expect(answer).toHaveCount(0);
  const question = panel.getByLabel("Question (ASK, SELECT or CONSTRUCT)", { exact: true });
  await question.press("Control+Enter");
  await expect(answer).toHaveText("Proved: the answer has 3 rows.");
  await expect(panel.getByRole("table", { name: "Proved answer" })).toContainText('"London"');

  await question.fill("SELECT ?x WHERE {");
  await run.click();
  await expect(panel.getByRole("alert")).toContainText(/expected|error/i);
  const facts = panel.getByLabel("Facts to sign (CONSTRUCT or DESCRIBE)", { exact: true });
  await facts.fill("DELETE WHERE { ?s ?p ?o }");
  await run.click();
  await expect(panel.getByRole("alert")).toContainText("CONSTRUCT or DESCRIBE");
}

/** Other data: a value the credential can't hold is named and the answer does not count it. */
export async function zkOwnData(page: Page) {
  await replaceStore(page, "", '<urn:a> <urn:size> 1.5e0 ; <urn:p> "kept" . GRAPH <urn:g> { <urn:b> <urn:p> "named" . }');
  await page.locator('[data-tool="zk"]').click();
  const panel = page.locator('[data-tool-panel="zk"]');
  await panel.getByLabel("Question (ASK, SELECT or CONSTRUCT)", { exact: true })
    .fill("SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o FILTER(isLiteral(?o)) }");
  await panel.getByRole("button", { name: "Prove and check" }).click();
  await expect(panel.getByRole("table", { name: "Proved answer" })).toContainText('"2"');
  await expect(panel.getByRole("note")).toHaveText("1 fact could not be signed, so the answer does not cover it.");
  await expect(panel.getByRole("table", { name: "Facts left out" })).toContainText("<urn:size>");
}
