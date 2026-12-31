// Ask in plain language, against a stand-in for the model: no real service is called.
import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";

import { webExpect as expect, webTest as test } from "../support/index.ts";
import { replaceStore } from "../support/query-tool.ts";

const KEY = "sk-test-0123456789";
const QUESTION = "Which people live in London?";
const FOAF = "PREFIX foaf: <http://xmlns.com/foaf/0.1/>\nPREFIX ex: <http://example.org/>\n";
const GOOD = `${FOAF}SELECT ?name WHERE { ?p foaf:name ?name ; ex:city "London" }`;
/** The sample data have no such property. */
const UNKNOWN = `${FOAF}SELECT ?name WHERE { ?p foaf:name ?name ; ex:town "London" }`;
const fenced = (query: string) => `Here it is:\n\`\`\`sparql\n${query}\n\`\`\``;

const bar = (page: Page) => page.locator("[data-ask-bar]");
const status = (page: Page) => page.locator("[data-ask-status]");
const editor = (page: Page) => page.locator("#repl-query");
const cors = { "access-control-allow-origin": "*", "access-control-allow-headers": "*" };

/** Plays Anthropic's API with these replies in order. Returns the prompts it got. */
async function anthropic(page: Page, replies: string[]): Promise<string[]> {
  const prompts: string[] = [];
  await page.route("https://api.anthropic.com/v1/**", (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") return route.fulfill({ status: 204, headers: cors });
    if (request.headers()["x-api-key"] !== KEY) {
      return route.fulfill({
        status: 401, headers: cors, json: { error: { message: "invalid x-api-key" } },
      });
    }
    if (request.url().includes("/models")) {
      return route.fulfill({ headers: cors, json: { data: [{ id: "model-b" }, { id: "model-a" }] } });
    }
    const { model, messages } = request.postDataJSON();
    expect(model).toBe("model-a");
    prompts.push(messages[0].content);
    const text = replies[prompts.length - 1];
    return route.fulfill({
      headers: cors, json: { content: [{ type: "text", text }], stop_reason: "end_turn" },
    });
  });
  return prompts;
}

async function openAsk(page: Page) {
  await page.getByRole("button", { name: "Ask", exact: true }).click();
  await expect(bar(page).getByLabel("Service")).toBeFocused();
}

async function chooseModel(page: Page) {
  await openAsk(page);
  await bar(page).getByLabel("Your key").fill(KEY);
  await bar(page).getByRole("button", { name: "List models" }).click();
  await bar(page).getByLabel("Model", { exact: true }).selectOption("model-a");
  await bar(page).getByRole("button", { name: "Use this model" }).click();
  await expect(bar(page).getByLabel("Your question")).toBeFocused();
}

async function ask(page: Page, question = QUESTION) {
  await bar(page).getByLabel("Your question").fill(question);
  await bar(page).getByLabel("Your question").press("Enter");
}

test("a question becomes a checked query, and its rows are shown", async ({ page }) => {
  const prompts = await anthropic(page, [fenced(UNKNOWN), fenced(GOOD)]);
  await chooseModel(page);
  await expect(status(page)).toContainText("goes to api.anthropic.com");

  await bar(page).getByLabel("Your question").fill(QUESTION);
  await bar(page).getByRole("button", { name: "Show what is sent" }).click();
  const preview = bar(page).getByRole("region", { name: "This would go to api.anthropic.com" });
  await expect(preview).toContainText(QUESTION);
  await expect(preview).toContainText("foaf:name");
  expect(prompts).toEqual([]);
  const previewed = await preview.locator("pre").textContent();

  await ask(page);
  await expect(status(page)).toContainText("model-a wrote the query below");
  await expect(editor(page)).toHaveValue(`# ${QUESTION}\n${GOOD}`);
  const rows = page.locator('[data-result-kind="select"] tbody tr');
  await expect(rows).toHaveCount(2);
  await expect(rows).toContainText(["Alice", "Carol"]);

  // The first query named a property that the data lack, so the model was asked again.
  expect(prompts).toHaveLength(2);
  expect(prompts[0]).toBe(previewed);
  expect(prompts[1]).toContain("http://example.org/town");
  await bar(page).getByRole("button", { name: "Show the conversation" }).click();
  await expect(bar(page).locator("section h3")).toHaveText([
    "Sent 1", "Reply 1", "Refused", "Sent 2", "Reply 2",
  ]);
  const { violations } = await new AxeBuilder({ page }).include("[data-ask-bar]").analyze();
  expect(violations).toEqual([]);

  // The query that stood in the editor is one step back.
  await page.keyboard.press("ControlOrMeta+k");
  await expect(page.getByRole("option", { name: /SELECT \?name \?age/ })).toHaveCount(1);
});

test("the key is saved nowhere, and a reload forgets it", async ({ page }) => {
  await anthropic(page, [fenced(GOOD)]);
  await chooseModel(page);
  await ask(page);
  await expect(status(page)).toContainText("wrote the query");
  const saved = () => page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, document.cookie]));
  // The editor text is saved a moment after it changes: only then is there something to look at.
  await expect.poll(saved).toContain(QUESTION);
  expect(await saved()).not.toContain(KEY);
  expect(await page.content()).not.toContain(KEY);

  await page.reload();
  await openAsk(page);
  await expect(bar(page).getByLabel("Your key")).toHaveValue("");
});

test("a query that never passes the checks is shown and not run", async ({ page }) => {
  const prompts = await anthropic(page, [fenced(UNKNOWN), fenced("DELETE WHERE { ?s ?p ?o }"), fenced(UNKNOWN)]);
  await chooseModel(page);
  await ask(page);
  await expect(status(page)).toContainText("No query passed the checks");
  await expect(status(page)).toContainText("has not run");
  await expect(editor(page)).toHaveValue(`# ${QUESTION}\n${UNKNOWN}`);
  await expect(page.locator("[data-result-kind]")).toHaveCount(0);
  expect(prompts).toHaveLength(3);
});

test("a wrong key and Stop leave the editor as it was", async ({ page }) => {
  await anthropic(page, []);
  await openAsk(page);
  const before = await editor(page).inputValue();
  await bar(page).getByLabel("Your key").fill("wrong");
  await bar(page).getByRole("button", { name: "List models" }).click();
  await expect(bar(page)).toContainText("api.anthropic.com refused the key: invalid x-api-key");
  await bar(page).getByLabel("Model", { exact: true }).fill("model-a");
  await bar(page).getByRole("button", { name: "Use this model" }).click();
  await ask(page);
  await expect(status(page)).toContainText("refused the key");

  // This one never answers.
  await page.route("https://api.anthropic.com/v1/messages", () => {});
  await ask(page);
  await expect(status(page)).toContainText("Waiting for model-a");
  await page.keyboard.press("Enter");
  await expect(status(page)).toContainText("Waiting for model-a");
  await bar(page).getByRole("button", { name: "Stop" }).click();
  await expect(status(page)).toHaveText("Stopped.");
  await expect(bar(page).getByRole("button", { name: "Ask" })).toBeFocused();
  await expect(editor(page)).toHaveValue(before);
});

test("a model on this computer answers for one named graph", async ({ page }) => {
  await replaceStore(page, "PREFIX ex: <http://example.org/>", `
    ex:a ex:label "outside" .
    GRAPH <urn:g> { ex:b ex:label "inside" }`);
  let sent = "";
  await page.route("http://localhost:11434/v1/chat/completions", (route) => {
    if (route.request().method() === "OPTIONS") return route.fulfill({ status: 204, headers: cors });
    expect(route.request().headers().authorization).toBeUndefined();
    sent = route.request().postDataJSON().messages[0].content;
    const content = fenced("PREFIX ex: <http://example.org/> SELECT ?label WHERE { ?s ex:label ?label }");
    return route.fulfill({ headers: cors, json: { choices: [{ message: { content } }] } });
  });
  await openAsk(page);
  await bar(page).getByLabel("Service").selectOption("other");
  await bar(page).getByLabel("Model", { exact: true }).fill("small-model");
  await bar(page).getByRole("button", { name: "Use this model" }).click();
  await bar(page).getByLabel("Graph").selectOption("urn:g");
  await ask(page, "Which labels are there?");
  await expect(editor(page)).toHaveValue(/FROM <urn:g>/);
  const rows = page.locator('[data-result-kind="select"] tbody tr');
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("inside");
  expect(sent).toContain("inside");
  expect(sent).not.toContain("outside");
});
