import { AxeBuilder } from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { expect, replaceStore } from "./index.ts";
import { EXPLORE_PREFIXES } from "./explore-data.ts";

type Tool = "vector" | "geosparql";
const folder = (tool: Tool) => tool === "vector" ? "vectors" : "geo";
type Panel = Tool | "odrl" | "lineage" | "federated-plan" | "zk" | "mpc";
const selector = (tool: Panel) => `[data-tool-panel="${tool}"]`;

async function open(page: Page, tool: Tool) {
  await page.locator(`[data-tool="${tool}"]`).click();
  return page.locator(selector(tool));
}

export async function checkPanel(page: Page, tool: Panel) {
  const { violations } = await new AxeBuilder({ page })
    .include(selector(tool))
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"])
    .analyze();
  expect(violations.map((v) => [v.id, v.nodes.map((n) => n.target)])).toEqual([]);
}

export async function unavailable(page: Page, tool: Tool) {
  const path = `/wasm/${folder(tool)}/`;
  expect(await page.evaluate((s) => performance.getEntriesByType("resource")
    .filter((r) => r.name.includes(s)).length, path)).toBe(0);
  await page.route(`**${path}**`, (route) => route.fulfill({
    contentType: "application/javascript",
    body: 'export default () => { throw Error("offline") }',
  }));
  const panel = await open(page, tool);
  await expect(panel.getByRole("alert")).toContainText("unavailable");
  await expect(panel.getByRole("button", { name: "Retry" })).toBeVisible();
  await expect(panel.getByRole("button", { name: "Add sample data" })).toHaveCount(0);
}

const shapes = `
  ex:place geo:hasGeometry ex:point .
  ex:point geo:asWKT "<http://www.opengis.net/def/crs/OGC/1.3/CRS84> POINT(1 1)"^^geo:wktLiteral .
  ex:region geo:hasGeometry ex:box .
  ex:box geo:asWKT "POLYGON((0 0, 2 0, 2 2, 0 2, 0 0))"^^geo:wktLiteral .
  GRAPH ex:paths { ex:line geo:asWKT "LINESTRING(0 0, 3 1)"^^geo:wktLiteral }
`;

export async function geometryJourney(page: Page) {
  await replaceStore(page, EXPLORE_PREFIXES, shapes);
  const panel = await open(page, "geosparql");
  const editor = panel.getByLabel("GeoSPARQL query", { exact: true });
  const run = panel.getByRole("button", { name: "Run query" });
  const rows = panel.locator("tbody tr");
  await run.click();
  await expect(rows).toHaveCount(3);
  await expect(panel.getByText("Add sample data")).toHaveCount(0);
  await expect(panel.locator('[data-geometry="polygon"]')).toBeVisible();
  await expect(panel.locator('[data-geometry="line"]')).toBeVisible();
  await expect(panel.locator("[data-geo-row] circle").last()).toBeVisible();

  const row = panel.getByRole("button", { name: "Select row 1" });
  await row.press("Space");
  const box = panel.locator('[data-geo-row="0"]');
  await expect(box).toHaveAttribute("aria-pressed", "true");
  await box.focus();
  await box.press("ArrowRight");
  const line = panel.locator('[data-geo-row="1"]');
  await expect(line).toBeFocused();
  await line.press("Enter");
  await expect(row).toHaveAttribute("aria-pressed", "false");
  await expect(rows.nth(1)).toHaveAttribute("data-selected", "true");
  await checkPanel(page, "geosparql");

  await panel.getByRole("button", { name: "Buffer" }).click();
  await run.click();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("POLYGON");

  await panel.getByRole("button", { name: "Topology property" }).click();
  const toggle = panel.getByRole("switch", { name: "Compute topology properties" });
  await expect(toggle).toBeChecked();
  await run.click();
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText("place");
  await toggle.click();
  await expect(rows).toHaveCount(0);
  await run.click();
  await expect(panel.getByText("0 rows")).toBeVisible();

  const named = `${EXPLORE_PREFIXES} SELECT ?g { GRAPH ex:paths { ?s geo:asWKT ?g } }`;
  await editor.fill(named);
  await editor.press("Control+Enter");
  await expect(rows).toContainText("LINESTRING");
  await replaceStore(page, EXPLORE_PREFIXES, shapes.replace("3 1", "3 2"));
  await open(page, "geosparql");
  await expect(editor).toHaveValue(named);
  await expect(rows).toHaveCount(0);
  await run.click();
  await expect(rows).toContainText("3 2");

  await editor.fill(`${EXPLORE_PREFIXES} SELECT ?bad ?empty WHERE {
    BIND("<urn:unknown> POINT(1 1)"^^geo:wktLiteral AS ?bad)
    BIND("POINT EMPTY"^^geo:wktLiteral AS ?empty)
  }`);
  await run.click();
  const skipped = panel.locator("[data-map-skipped]");
  await expect(skipped).toContainText(/Row 1, \?bad.*(CRS|urn:unknown)/i);
  await expect(skipped).toContainText(/Row 1, \?empty.*empty/i);
  await expect(panel.locator("[data-geo-row]")).toHaveCount(0);

  await editor.fill(`${EXPLORE_PREFIXES} SELECT ?point ?ambiguous WHERE {
    BIND("<Point><pos>2 3</pos></Point>"^^geo:gmlLiteral AS ?point)
    BIND("<Point><pos>2 3</pos><posList>4 5</posList></Point>"^^geo:gmlLiteral AS ?ambiguous)
  }`);
  await run.click();
  await expect(skipped).toContainText(/Row 1, \?ambiguous.*conflicting positions/i);
  await expect(panel.locator("[data-geo-row]")).toHaveAccessibleName("Row 1, ?point");
}

const vectorData = `
  ex:a rdfs:label "Oak Park" ; ex:coords "1,0" .
  ex:b rdfs:label "Oak Parks" ; ex:coords "[0,1]" .
  GRAPH ex:more { ex:c rdfs:label "Cedar" ; ex:coords "[1,0]" }
`;

export async function vectorJourney(page: Page) {
  await replaceStore(page, EXPLORE_PREFIXES, vectorData);
  const panel = await open(page, "vector");
  const stats = panel.locator("[data-vector-stats]");
  const hits = panel.locator("[data-vector-hit]");
  const seed = panel.locator("[data-vector-seed]");
  const source = panel.getByLabel("Vector source");
  const search = panel.getByRole("searchbox");
  await expect(stats).toContainText("3 vectors");
  await expect(panel).toContainText("spelling, not meaning");
  await expect(panel.getByText("Add sample data")).toHaveCount(0);
  await search.fill("oak parks");
  await search.press("Enter");
  await expect(seed).toContainText("Oak Parks");
  await panel.getByRole("spinbutton").fill("1");
  await expect(hits).toHaveCount(1);
  await expect(hits).toContainText("Oak Park");
  await hits.click();
  await expect(seed).toContainText("http://example.org/a");
  await expect(seed).toBeFocused();

  await source.selectOption("predicate");
  await panel.getByLabel("Vector predicate").selectOption("http://example.org/coords");
  await expect(stats).toContainText("3 vectors · 2 dimensions");
  await expect(hits).toHaveCount(1);
  await expect(hits).toContainText("Cedar");
  await expect(hits).toContainText("1.0000");
  await panel.getByText("Advanced SPARQL", { exact: true }).click();
  const editor = panel.getByLabel("Vector query", { exact: true });
  await editor.press("Control+Enter");
  await expect(panel.locator("tbody tr")).toContainText("http://example.org/c");
  await editor.fill('PREFIX vec: <http://sparq.dev/vec#> ASK { ?x vec:nearest ("0,1" 1) }');
  await editor.press("Control+Enter");
  await expect(panel).toContainText("ASK returned true");
  await checkPanel(page, "vector");

  await replaceStore(page, EXPLORE_PREFIXES, vectorData.replace("Cedar", "Birch"));
  await open(page, "vector");
  await expect(hits).toContainText("Birch");
  await expect(panel.getByText("ASK returned true")).toHaveCount(0);

  await source.selectOption("json");
  await expect(hits).toHaveCount(0);
  const upload = (json: string) => panel.getByLabel("Vector JSON file").setInputFiles({
    name: "vectors.json", mimeType: "application/json", buffer: Buffer.from(json),
  });
  await upload('{"http://example.org/a":[1],"http://example.org/a":[2]}');
  await expect(panel.getByRole("alert")).toContainText("Duplicate IRI http://example.org/a");
  await upload('{"http://example.org/a":[1],"http://example.org/b":[-1],"urn:missing":[1]}');
  await expect(stats).toContainText("2 vectors · 1 dimension · 1 IRI not in the data");
  await expect(hits).toContainText("Oak Parks");
  await expect(hits).toContainText("-1.0000");
}

export async function sampleJourney(page: Page, tool: Tool) {
  await replaceStore(page, EXPLORE_PREFIXES, "ex:keep ex:has ex:value .");
  const panel = await open(page, tool);
  const add = panel.getByRole("button", { name: "Add sample data" });
  await add.click();
  await expect(panel.getByText("Sample added to the workspace.")).toBeVisible();
  await expect(add).toHaveCount(0);
  if (tool === "vector") {
    await expect(panel.locator("[data-vector-stats]")).toContainText("4 vectors");
    await panel.getByText("Advanced SPARQL", { exact: true }).click();
  } else {
    for (const [label, count] of [["Distance", 5], ["Spatial join", 2], ["Buffer", 3]] as const) {
      await panel.getByRole("button", { name: label, exact: true }).click();
      await panel.getByRole("button", { name: "Run query" }).click();
      await expect(panel.locator("tbody tr")).toHaveCount(count);
      await expect(panel.locator("[data-geo-row]")).toHaveCount(count);
    }
  }
  await panel.locator("textarea").fill(`${EXPLORE_PREFIXES} ASK { ex:keep ex:has ex:value }`);
  await panel.getByRole("button", { name: "Run query" }).click();
  await expect(panel).toContainText("ASK returned true");
}
