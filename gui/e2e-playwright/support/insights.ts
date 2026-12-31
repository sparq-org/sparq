import { readFile } from "node:fs/promises";
import type { Page } from "@playwright/test";
import { checkPanel } from "./dataset-tools.ts";
import { expect, readIpcLog, replaceStore, runInQueryTool } from "./index.ts";

export async function policyChecks(page: Page) {
  await page.locator('[data-tool="odrl"]').click();
  const panel = page.locator('[data-tool-panel="odrl"]');
  const rules = panel.locator("[data-odrl-rules] tbody tr");
  await expect(rules).toHaveCount(3);
  await expect(rules.locator('[data-odrl-conflict="possible"]')).toHaveCount(4);
  await expect(panel.getByText(/Possible means/)).toBeVisible();
  const a = panel.locator("[data-odrl-policy]");
  const b = panel.locator("[data-odrl-compare]");
  const prefix = "@prefix o: <http://www.w3.org/ns/odrl/2/> . ";
  const broad = prefix + "<urn:p> o:permission [ o:action o:use ] . # keep this";
  await b.fill(prefix + "<urn:q> o:permission [ o:action o:read ; o:target <urn:a> ] .");
  await a.fill(broad);
  const comparison = panel.locator("[data-odrl-comparison]");
  await expect(comparison.locator("strong")).toHaveText(["Yes", "No"]);
  await a.fill(broad.replace("o:permission", "o:conflict o:perm ; o:permission"));
  await expect(panel.locator("[data-odrl-refusal]")).toContainText(/refused/i);
  await expect(comparison.locator("strong")).toHaveText(["Unknown", "Unknown"]);
  await expect(comparison).toContainText("Unknown means");

  await a.fill(broad);
  const form = panel.getByRole("form", { name: "Add rule" });
  await form.getByLabel("Rule type").selectOption("prohibition");
  await form.getByLabel("Target IRI").fill("urn:a");
  await form.getByLabel("Party IRI").fill("urn:reader");
  await form.getByRole("button", { name: "Add rule" }).click();
  await expect(rules).toHaveCount(2);
  await expect(rules.last()).toContainText("urn:reader");
  expect((await a.inputValue()).startsWith(broad + "\n")).toBe(true);
  await checkPanel(page, "odrl");
}

export async function lineageJourney(page: Page, host: "web" | "desktop") {
  await replaceStore(page, "", 'GRAPH <urn:g> { <urn:s> <urn:p> "Draft" . }');
  await page.locator('[data-tool="lineage"]').click();
  const panel = page.locator('[data-tool-panel="lineage"]');
  const inputs = panel.locator("[data-lineage-inputs]");
  await expect(inputs).toHaveValue("urn:g");
  await expect(panel).toContainText("does not trace which input a triple came from");
  const run = panel.locator("[data-lineage-run]");
  await inputs.fill("urn:g\ninvalid");
  await run.click();
  await expect(panel.getByRole("alert")).toContainText("line 2");
  await inputs.fill("urn:g\nurn:extra");
  await panel.locator("[data-lineage-agent]").fill("urn:editor");
  await run.click();
  await expect(panel.locator("[data-lineage-count]")).toContainText("1 derived triple");
  await expect(panel.getByRole("table", { name: "Derived triples" })).toContainText("Draft");
  await expect(panel.locator('[data-result-view="graph"]')).toBeVisible();
  const turtle = panel.locator("[data-lineage-turtle]");
  await expect(turtle).toContainText("urn:extra");
  await expect(turtle).toContainText("urn:editor");
  await expect(turtle).toContainText("prov:wasGeneratedBy");
  const entity = await panel.locator("[data-lineage-entity]").innerText();
  const activity = await panel.locator("[data-lineage-activity]").innerText();
  await checkPanel(page, "lineage");

  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await panel.getByRole("button", { name: "Copy Turtle" }).click();
  await expect(panel.getByText("Turtle copied.")).toBeVisible();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(await turtle.textContent());
  const downloaded = page.waitForEvent("download");
  await panel.getByRole("button", { name: "Download Turtle" }).click();
  const download = await downloaded;
  expect(download.suggestedFilename()).toBe("lineage.ttl");
  expect(await readFile(await download.path(), "utf8")).toBe(await turtle.textContent());

  const loads = async () => (await readIpcLog(page)).filter((item) => item.cmd === "load_text");
  if (host === "desktop") expect(await loads()).toHaveLength(0);
  // Everything here reads the workspace and changes nothing in it.
  const missing = panel.getByRole("region", { name: "Missing answer" });
  const reason = missing.locator("[data-missing-reason]");
  const explain = missing.getByRole("button", { name: "Explain" });
  await explain.click();
  await expect(reason).toHaveText(
    'nothing matches ?s ?p ?o; there is GRAPH <urn:g> { <urn:s> <urn:p> "Draft" . }',
  );
  await missing.locator("[data-missing-query]").fill("SELECT * { GRAPH ?g { ?s ?p ?o } }");
  await expect(reason).toHaveCount(0);
  await explain.click();
  await expect(reason).toHaveText(/^The query returns answers/);
  await missing.locator("[data-missing-query]").fill('SELECT * { GRAPH ?g { ?s ?p ?o } FILTER(?o != "Draft") }');
  const values = missing.getByLabel(/^Expected values/);
  await values.fill("<urn:s>");
  await explain.click();
  await expect(missing.getByRole("alert")).toContainText("line 1");
  await values.fill("?s = <urn:s>");
  await explain.click();
  await expect(reason).toHaveText(
    'FILTER (?o != "Draft") rejects every solution that reaches it, for example ?o = "Draft"',
  );
  await values.fill("?s = <urn:t>");
  await expect(reason).toHaveCount(0);
  await missing.locator("[data-missing-query]").fill("SELECT * { GRAPH ?g { ?s ?p ?o } }");
  await values.fill('?g = <urn:g>\n?o = "Draft"');
  await missing.locator("[data-missing-query]").press("Control+Enter");
  await expect(reason).toHaveText("The query returns this answer.");
  await expect(turtle).toContainText("urn:extra");

  const add = panel.getByRole("button", { name: "Add to workspace" });
  await expect(add).toBeEnabled();
  await add.click();
  await expect(panel.locator("[data-lineage-status]")).toContainText("Added");
  await expect(add).toBeDisabled();
  if (host === "desktop") {
    const calls = await loads();
    expect(calls).toHaveLength(1);
    const args = calls[0].args as { text: string };
    expect(args).toMatchObject({ format: "nquads", preserveGraphs: true });
    expect(args.text).toContain(`<urn:s> <urn:p> "Draft" <${entity}> .`);
    expect(args.text).toContain(`<${entity}> <http://www.w3.org/ns/prov#wasGeneratedBy> <${activity}> .`);
  } else {
    await runInQueryTool(page, `ASK {
      GRAPH <${entity}> { <urn:s> <urn:p> "Draft" }
      <${entity}> <http://www.w3.org/ns/prov#wasGeneratedBy> <${activity}>
    }`, "ask");
    await expect(page.locator('[data-result-kind="ask"]')).toContainText("true");
  }
}

export async function federationJourney(page: Page) {
  const requests: string[] = [];
  const description = "<> a <http://www.w3.org/ns/sparql-service-description#Service> .";
  const stats = "<> <http://rdfs.org/ns/void#triples> 10 .";
  await page.route("https://source.example/**", (route) => {
    const url = route.request().url();
    requests.push(url);
    return route.fulfill({
      headers: { "access-control-allow-origin": "*" },
      contentType: "text/turtle", body: url.endsWith("/void") ? stats : description,
    });
  });
  await page.locator('[data-tool="plan"]').click();
  const open = page.getByRole("button", { name: "Federated plan", exact: true });
  await open.click();
  const panel = page.locator('[data-tool-panel="federated-plan"]');
  await expect(panel).toContainText("never executes");
  const query = panel.getByLabel("Federated SELECT", { exact: true });
  const run = panel.locator("[data-fed-plan]");
  await expect(panel.locator("[data-fed-source]")).toHaveCount(3);
  await expect(panel.locator('[data-fed-source="1"]').getByRole("button", { name: "Read descriptors" })).toBeDisabled();
  await run.click();
  const result = panel.locator("[data-fed-result]");
  const patterns = result.getByRole("table", { name: "Source selection" }).locator("tbody tr");
  await expect(patterns).toHaveCount(4);
  await expect(patterns.first().locator("td").last()).toHaveText("2, 3");
  await expect(result.locator('[data-plan-source="federated"]')).toContainText("estimated cost");
  const endpoint = result.locator('[data-fed-requests="1"]');
  await expect(endpoint.locator("pre")).toContainText("FILTER");
  await expect(endpoint).toContainText("Pushed filters · 1");
  await expect(endpoint).toContainText("Filters kept local · 2");
  await expect(result.getByText(/One pattern per request/)).toHaveCount(2);
  await checkPanel(page, "federated-plan");

  await query.fill("SELECT * { ?s ?p ?o OPTIONAL { ?s ?p ?x } }");
  await expect(result).toHaveCount(0);
  await run.click();
  await expect(panel.getByRole("alert")).toContainText(/OPTIONAL/i);
  await panel.getByRole("button", { name: "Add source" }).click();
  const source = panel.locator('[data-fed-source="4"]');
  await source.getByLabel("Endpoint URL").fill("https://source.example/sparql");
  const pasted = "# pasted\n" + description;
  await source.getByLabel("Service description").fill(pasted);
  await page.getByRole("button", { name: "Query plan", exact: true }).click();
  await open.click();
  await expect(source.getByLabel("Service description")).toHaveValue(pasted);
  expect(requests).toEqual([]);
  await source.getByRole("button", { name: "Read descriptors" }).click();
  await expect(source.getByLabel("VoID")).toHaveValue(stats);
  await expect(source.getByLabel("Service description")).toHaveValue(pasted);
  expect(requests.sort()).toEqual(["https://source.example/.well-known/void", "https://source.example/sparql"]);
}
