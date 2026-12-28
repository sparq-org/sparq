// Graph lenses in the browser persona, over the REAL in-tab wasm engine: every node and link
// asserted here came out of a lens query, so the expectations are exact.
//
// Stable selectors (declared E2E hooks):
//   [data-graph-side="lens"]     — switches the Graph view tool to lenses
//   [data-lens-start]            — runs the start query
//   [data-graph-node="<term>"]   — a drawn node, by its N-Triples term
//   [data-graph-edge="s p o"]    — a drawn link; data-asserted="false" when only described
//   [data-annotation-badge] / [data-annotation-popover] — RDF 1.2 annotations of a link
//   [data-lens-panel] / [data-lens-details] — the side panel and its table
//   [data-lens-news] / [data-lens-error] / [data-lens-truncated] / [data-lens-stale]
//
// Determinism rules: NO fixed waits; web-first assertions only.

import {
  ex,
  EX,
  expectGraph,
  importLens,
  lensNode,
  openLensTool,
  importDocument,
  webExpect as expect,
  webTest as test,
  type LensFile,
} from "../support/index.ts";

const RDF = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const TYPE = `<${RDF}type>`;
const FOAF = "http://xmlns.com/foaf/0.1/";
const KNOWS = `<${FOAF}knows>`;

const COMPANY = `PREFIX ex: <${EX}>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
ex:alice a ex:Person ; rdfs:label "Alice" ; ex:size 1 ;
  ex:knows ex:bob ~ ex:claim {| ex:since 2020 {| ex:checkedBy ex:carol |} |} .
ex:bob a ex:Person ; rdfs:label "<b>Bob</b>" ; ex:size 4 ; ex:worksAt ex:acme .
ex:acme a ex:Company ; rdfs:label "Acme" ; ex:motto "say \\"hi\\" }" ; ex:owns ex:shop .
ex:shop ex:motto "say \\"hi\\" }" .
_:rumour <${RDF}reifies> <<( ex:alice ex:trusts ex:dan )>> ; ex:source ex:gossip .`;

const OUT: LensFile = {
  name: "Outgoing links",
  start: `PREFIX ex: <${EX}>
CONSTRUCT { ex:alice ex:knows ?o . ?r ?p ?v . ?r2 ?p2 ?v2 } WHERE {
  ex:alice ex:knows ?o .
  ?r <${RDF}reifies> <<( ex:alice ex:knows ?o )>> ; ?p ?v
  OPTIONAL { ?r2 <${RDF}reifies> <<( ?r ?p ?v )>> ; ?p2 ?v2 }
}`,
  expand: `CONSTRUCT { ?node ?p ?o } WHERE {
  ?node ?p ?o FILTER(isIRI(?o) && ?p != <${RDF}type>)
}`,
  nodes: `PREFIX ex: <${EX}>
SELECT ?node ?type ?label ?rank WHERE {
  ?node a ?type ; <http://www.w3.org/2000/01/rdf-schema#label> ?label OPTIONAL { ?node ex:size ?rank }
}`,
  edges: `SELECT ?edge ?label WHERE { VALUES (?edge ?label) { (<${EX}knows> "is a friend of") } }`,
  panel: `SELECT ?p ?o WHERE { ?node ?p ?o } ORDER BY ?p ?o`,
};

const ALICE_BOB = `${ex("alice")} ${ex("knows")} ${ex("bob")}`;
const BOB_ACME = `${ex("bob")} ${ex("worksAt")} ${ex("acme")}`;
const ACME_SHOP = `${ex("acme")} ${ex("owns")} ${ex("shop")}`;

test.describe("graph lenses (web persona)", () => {
  test.beforeEach(async ({ page }) => {
    await openLensTool(page);
  });

  test("the built-in lens draws the sample data, with types, sizes and details", async ({
    page,
  }) => {
    await page.locator("[data-lens-start]").click();
    const people = ["alice", "bob", "carol", "dan"].map(ex);
    const person = `<${FOAF}Person>`;
    await expectGraph(
      page,
      [...people, person],
      [
        ...people.map((p) => `${p} ${TYPE} ${person}`),
        ...["alice bob", "alice carol", "bob alice", "carol alice", "carol dan"].map((pair) => {
          const [s, o] = pair.split(" ").map(ex);
          return `${s} ${KNOWS} ${o}`;
        }),
      ],
    );
    // Type is a shape and a legend entry, not only a colour. ?rank counts links.
    await expect(lensNode(page, ex("alice"))).toHaveAttribute("data-shape", "circle");
    await expect(lensNode(page, person)).toHaveAttribute("data-shape", "ring");
    await expect(page.locator("[data-lens-legend] li")).toHaveText([
      "foaf:Person (4)",
      "No type (1)",
    ]);
    await expect(lensNode(page, ex("carol"))).toHaveAccessibleName(
      `Carol, type foaf:Person, rank 4, ${ex("carol")}`,
    );

    // Plain values are in the side panel. Everything linked is drawn already, and it says so.
    await lensNode(page, ex("dan")).click();
    await expect(page.locator("[data-lens-details] tbody tr")).toHaveCount(4);
    await expect(page.locator("[data-lens-details]")).toContainText("Cardiff");
    await expect(page.locator("[data-lens-news]")).toHaveText("Opening Dan added nothing new.");
  });

  test("the built-in lens works on named graphs, plain values, blank nodes and annotations", async ({
    page,
  }) => {
    await importDocument(
      page,
      `PREFIX ex: <${EX}>
ex:g { ex:a ex:in ex:b . ex:b ex:at [ ex:street "High St" ] }
ex:only ex:value "just text" .
ex:x ex:p ex:y {| ex:conf 0.5 |} .`,
      "trig",
    );
    await page.locator("[data-lens-start]").click();
    const links = page.locator("[data-graph-edge]");
    await expect(links).toHaveCount(4);
    for (const triple of [
      `${ex("a")} ${ex("in")} ${ex("b")}`,
      `${ex("only")} ${ex("value")} "just text"`,
      `${ex("x")} ${ex("p")} ${ex("y")}`,
    ]) {
      await expect(page.locator(`[data-graph-edge='${triple}']`)).toHaveCount(1);
    }
    await expect(page.locator("[data-annotation-badge]")).toHaveCount(1);

    // Opening the node before a blank node shows what the blank node holds…
    await lensNode(page, ex("b")).click();
    await expect(page.locator('[data-graph-node=\'"High St"\']')).toBeVisible();
    // …because the blank node itself has no name to query by, and the panel says that.
    await page.locator('[data-graph-node^="_:"]').click();
    await expect(page.locator("[data-lens-panel]")).toContainText("blank node");
    await expect(page.locator("[data-lens-panel] button")).toHaveCount(0);
  });

  test("nodes open and close by mouse and keyboard, and what is drawn stays in place", async ({
    page,
  }) => {
    await importDocument(page, COMPANY);
    await importLens(page, OUT);
    // An imported lens is selected, but nothing in it runs until Start.
    await expect(page.locator("[data-lens-news]")).toContainText("have not run yet");
    await expect(page.locator("[data-graph-node]")).toHaveCount(0);
    await page.locator("[data-lens-start]").click();
    await expectGraph(page, ["alice", "bob"].map(ex), [ALICE_BOB]);

    // Labels are text, whatever they hold.
    await expect(lensNode(page, ex("bob"))).toContainText("<b>Bob</b>");
    await expect(page.locator(`[data-graph-edge='${ALICE_BOB}']`)).toContainText("is a friend of");

    const onScreen = async (name: string) => {
      const box = await lensNode(page, ex(name)).boundingBox();
      return box && [Math.round(box.x), Math.round(box.y)];
    };
    const before = [await onScreen("alice"), await onScreen("bob")];
    await lensNode(page, ex("bob")).click();
    await expectGraph(page, ["alice", "bob", "acme"].map(ex), [ALICE_BOB, BOB_ACME]);
    expect([await onScreen("alice"), await onScreen("bob")]).toEqual(before);
    await expect(lensNode(page, ex("bob"))).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator("[data-lens-details] tbody tr")).toHaveText([
      "ex:size4",
      "ex:worksAtex:acme",
      "rdf:typeex:Person",
      "rdfs:label<b>Bob</b>",
    ]);

    // One Tab stop, then arrow keys. Every node can be reached and opened without a mouse.
    await lensNode(page, ex("bob")).press("Home");
    await expect(lensNode(page, ex("alice"))).toBeFocused();
    // A key with a modifier belongs to the browser.
    await page.keyboard.press("Control+End");
    await expect(lensNode(page, ex("alice"))).toBeFocused();
    await page.keyboard.press("End");
    await expect(page.locator("[data-annotation-badge]").last()).toBeFocused();
    await expect(page.locator('[data-lens-view] svg [tabindex="0"]')).toHaveCount(1);
    await lensNode(page, ex("acme")).focus();
    await page.keyboard.press("Enter");
    await expectGraph(page, ["alice", "bob", "acme", "shop"].map(ex), [
      ALICE_BOB,
      BOB_ACME,
      ACME_SHOP,
    ]);

    // Closing bob takes acme away, and with it what opening acme had added.
    await lensNode(page, ex("bob")).focus();
    await page.keyboard.press("Enter");
    await expect(lensNode(page, ex("bob"))).toHaveAttribute("aria-current", "true");
    await page.keyboard.press("Enter");
    await expectGraph(page, ["alice", "bob"].map(ex), [ALICE_BOB]);
    await expect(page.locator("[data-lens-news]")).toHaveText("Closed <b>Bob</b>.");
  });

  test("annotations: a badge, shown on hover and focus, and in the list", async ({ page }) => {
    await importDocument(page, COMPANY);
    await importLens(page, OUT);
    await page.locator("[data-lens-start]").click();

    // One fact about the link, and one about that fact.
    const badge = page.locator(`[data-annotation-badge='${ALICE_BOB}']`);
    await expect(badge).toHaveAccessibleName("Annotations on ex:alice ex:knows ex:bob: 2");
    const popover = page.locator("[data-annotation-popover]");
    await expect(popover).toHaveCount(0);
    await badge.hover();
    await expect(popover).toContainText("ex:claim");
    await expect(popover.locator("[data-annotation-fact]").first()).toContainText('ex:since "2020"');
    await expect(
      popover.locator("[data-annotation-fact] [data-annotation-fact]"),
    ).toHaveText("ex:checkedBy ex:carol");
    // The pointer can move onto the popover without closing it.
    await popover.hover();
    await expect(popover).toBeVisible();
    await lensNode(page, ex("alice")).hover();
    await expect(popover).toHaveCount(0);

    await badge.focus();
    await expect(popover).toBeVisible();
    await expect(badge).toHaveAccessibleDescription(/ex:since "2020"/);
    await page.keyboard.press("Escape");
    await expect(popover).toHaveCount(0);

    await page.locator("[data-lens-list] summary").click();
    await expect(page.locator("[data-graph-links] > li")).toHaveCount(1);
    await expect(page.locator("[data-graph-links]")).toContainText("ex:checkedBy ex:carol");
  });

  test("a triple that is only described is drawn apart from stated ones", async ({ page }) => {
    await importDocument(page, COMPANY);
    // The plain query side draws annotations with the same component.
    await page.locator('[data-graph-side="query"]').click();
    await page.locator("#graph-view-query").fill(`PREFIX ex: <${EX}>
CONSTRUCT { ?r ?p ?o . ex:alice ex:knows ex:bob } WHERE { ?r ex:source ex:gossip ; ?p ?o }`);
    await page.locator("[data-graph-view-run]").click();
    const result = page.locator("[data-graph-view-result]");
    const trusts = result.locator(
      `[data-graph-edge='${ex("alice")} ${ex("trusts")} ${ex("dan")}']`,
    );
    await expect(trusts).toHaveAttribute("data-asserted", "false");
    await expect(result.locator(`[data-graph-edge='${ALICE_BOB}']`)).toHaveAttribute(
      "data-asserted",
      "true",
    );
    await expect(result.locator("[data-graph-node]")).toHaveCount(3);
    await expect(result.locator("[data-annotation-badge]")).toHaveCount(1);
    await expect(result.locator("[data-graph-unasserted-legend]")).toBeVisible();
  });

  test("a value is put into a query as a value, whatever characters it has", async ({ page }) => {
    await importDocument(page, COMPANY);
    await importLens(page, {
      ...OUT,
      start: `CONSTRUCT { ?s ?p ?o } WHERE { VALUES ?s { ${ex("acme")} } ?s ?p ?o FILTER(isLiteral(?o) && ?p = ${ex("motto")}) }`,
      expand: "CONSTRUCT { ?s ?p ?node } WHERE { ?s ?p ?node }",
    });
    await page.locator("[data-lens-start]").click();
    const motto = '"say \\"hi\\" }"';
    await expectGraph(page, [ex("acme"), motto], [`${ex("acme")} ${ex("motto")} ${motto}`]);
    await page.locator('[data-lens-view] [data-shape="box"]').click();
    await expectGraph(
      page,
      [ex("acme"), ex("shop"), motto],
      [`${ex("acme")} ${ex("motto")} ${motto}`, `${ex("shop")} ${ex("motto")} ${motto}`],
    );
  });

  test("a large result is cut, and the view says by how much", async ({ page }) => {
    const rows = Array.from({ length: 200 }, (_, i) => `ex:hub ex:to ex:n${i} .`).join("\n");
    await importDocument(page, `PREFIX ex: <${EX}>\n${rows}`);
    await importLens(page, {
      name: "All",
      start: "CONSTRUCT WHERE { ?s ?p ?o }",
      expand: "CONSTRUCT { ?node ?p ?o } WHERE { ?node ?p ?o }",
    });
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-graph-node]")).toHaveCount(150);
    await expect(page.locator("[data-lens-truncated]")).toContainText(
      "51 nodes and 51 links are not drawn",
    );
  });

  test("the built-in lens starts with a sample, and shows all links of an opened node or says what is missing", async ({
    page,
  }) => {
    const rows = Array.from({ length: 250 }, (_, i) => `ex:hub ex:to ex:n${i} .`).join("\n");
    await importDocument(page, `PREFIX ex: <${EX}>\n${rows}`);
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-graph-edge]")).toHaveCount(40);
    await expect(page.locator("[data-lens-news]")).toContainText("starts with a sample: up to 40");
    await expect(page.locator("[data-lens-truncated]")).toHaveCount(0);
    await lensNode(page, ex("hub")).click();
    await expect(page.locator("[data-lens-truncated]")).toContainText(
      "101 nodes and 101 links are not drawn",
    );
    await expect(page.locator("[data-lens-panel]")).toContainText("the first 200 of 250 rows");
  });

  test("changed data is announced, and an old graph is not mixed with new answers", async ({
    page,
  }) => {
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-graph-node]")).toHaveCount(5);
    await importDocument(page, COMPANY);
    await expect(page.locator("[data-lens-stale]")).toBeVisible();
    await lensNode(page, ex("alice")).click();
    await expect(page.locator("[data-lens-panel]")).toBeVisible();
    await expect(page.locator("[data-lens-details]")).toHaveCount(0);
    await expect(page.locator("[data-graph-node]")).toHaveCount(5);
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-lens-stale]")).toHaveCount(0);
    await expect(lensNode(page, ex("acme"))).toBeVisible();
  });

  test("make, check, rename, keep, export and delete a lens", async ({ page }) => {
    const select = page.locator("[data-lens-select]");
    const button = (name: string) =>
      page.locator("[data-lens-view]").getByRole("button", { name, exact: true });
    await expect(button("Edit")).toBeDisabled();
    await button("Duplicate").click();
    await expect(select.locator("option:checked")).toHaveText("Links around a node copy");

    await button("Edit").click();
    const editor = page.locator("[data-lens-editor]");
    await expect(editor.getByLabel("Name")).toBeFocused();
    const good = await editor.locator("#lens-query-expand").inputValue();
    await editor.getByLabel("Name").fill("Mine");
    await editor.locator("#lens-query-expand").fill("CONSTRUCT { ?node ?p ?o } WHERE { ?node ?p }");
    await editor.locator("#lens-query-panel").fill("DROP ALL");
    await editor.getByRole("button", { name: "Save lens" }).click();
    // The engine finds the syntax error, and the lens rules find the update.
    await expect(editor.locator('[data-lens-problem="expand"]')).toContainText("error at");
    await expect(editor.locator('[data-lens-problem="panel"]')).toContainText("only read data");
    await expect(editor.locator("#lens-query-expand")).toBeFocused();
    await editor.locator("#lens-query-expand").fill(good);
    await editor.locator("#lens-query-panel").fill("");
    await editor.getByRole("button", { name: "Save lens" }).click();
    await expect(editor).toHaveCount(0);
    // The button that was pressed is gone, so the keyboard focus moves on to the lens list.
    await expect(select).toBeFocused();
    await expect(select.locator("option")).toHaveText(["Links around a node", "Mine"]);

    // It belongs to the workspace, so it is there after a reload, and it still works.
    await page.reload();
    await openLensTool(page);
    await expect(select.locator("option")).toHaveText(["Links around a node", "Mine"]);
    await select.selectOption({ label: "Mine" });
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-graph-node]")).toHaveCount(5);

    const download = page.waitForEvent("download");
    await button("Export").click();
    const file = await download;
    expect(file.suggestedFilename()).toBe("mine.lens.json");
    const chunks: Buffer[] = [];
    for await (const chunk of await file.createReadStream()) chunks.push(Buffer.from(chunk));
    await importLens(page, Buffer.concat(chunks).toString());
    await expect(select.locator("option")).toHaveText(["Links around a node", "Mine", "Mine (2)"]);

    await button("Delete").press("Enter");
    await button("Keep").press("Enter");
    await expect(button("Delete")).toBeFocused();
    await button("Delete").press("Enter");
    await button("Yes, delete").press("Enter");
    await expect(select).toBeFocused();
    await expect(select.locator("option")).toHaveText(["Links around a node", "Mine"]);
  });

  test("a shared lens cannot change data or reach the network from the browser", async ({
    page,
  }) => {
    const select = page.locator("[data-lens-select] option");
    await importLens(page, { ...OUT, name: "Bad", panel: "DELETE WHERE { ?node ?p ?o }" });
    await expect(page.locator("[data-lens-error]")).toContainText(
      'Not imported. "Side panel": A lens can only read data',
    );
    await expect(select).toHaveCount(1);
    await importLens(page, "not a lens");
    await expect(page.locator("[data-lens-error]")).toContainText("not JSON");

    await importLens(page, {
      ...OUT,
      name: "Remote",
      start: "CONSTRUCT { ?s ?p ?o } WHERE { SERVICE <http://fed.example.org/sparql> { ?s ?p ?o } }",
    });
    await expect(page.locator("[data-lens-news]")).toContainText("allowlist");
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-lens-error]")).toContainText("native-only");

    // The sample data is all still there.
    await page.locator("[data-lens-select]").selectOption({ label: "Links around a node" });
    await page.locator("[data-lens-start]").click();
    await expect(page.locator("[data-graph-node]")).toHaveCount(5);
  });

  test("a saved lens this version cannot use is reported and kept", async ({ page }) => {
    await page.locator("[data-lens-view]").getByRole("button", { name: "Duplicate" }).click();
    const stored = () =>
      page.evaluate(() => {
        const prefix = "sparq.workspace.v1.";
        const key = prefix + localStorage.getItem(`${prefix}__last__`);
        const record = JSON.parse(localStorage.getItem(key) ?? "null") as {
          graphLenses?: unknown[];
        } | null;
        return record?.graphLenses?.length ?? 0;
      });
    await expect.poll(() => stored()).toBe(1);
    // The app writes its own record when the page goes away, so change it before the app starts.
    await page.addInitScript(() => {
      const prefix = "sparq.workspace.v1.";
      const key = prefix + localStorage.getItem(`${prefix}__last__`);
      const record = JSON.parse(localStorage.getItem(key) ?? "null") as {
        graphLenses?: unknown[];
      } | null;
      if (!record || record.graphLenses?.length !== 1) return;
      record.graphLenses.push({ id: "lens-9", name: "Newer", start: 4 });
      localStorage.setItem(key, JSON.stringify(record));
    });
    await page.reload();
    await openLensTool(page);
    const notice = page.locator("[data-lens-unreadable]");
    await expect(notice).toContainText('One saved lens of this workspace cannot be used');
    await expect(notice).toContainText('"Start" is not text');
    await expect(page.locator("[data-lens-select] option")).toHaveCount(2);
    // Saving another lens does not destroy it. Removing it is the user's choice.
    await page.locator("[data-lens-view]").getByRole("button", { name: "Duplicate" }).click();
    await expect.poll(() => stored()).toBe(3);
    await expect(notice).toBeVisible();
    await notice.getByRole("button", { name: "Remove" }).click();
    await expect(notice).toHaveCount(0);
    await expect.poll(() => stored()).toBe(2);
  });
});
