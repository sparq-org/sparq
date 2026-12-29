// Graph lenses in the desktop persona (mocked IPC): a lens query with SERVICE takes the native
// path under the workspace's allowlist, and its late answers are dropped. Real in-tab answers
// arrive at once, so only a held native answer can be late. The rest of the lens behaviour is
// covered over the real engine in graph-lens.web.spec.ts.

import {
  ex,
  expect,
  expectGraph,
  importLens,
  lensNode,
  openLensTool,
  readIpcLog,
  runInQueryTool,
  test,
} from "../support/index.ts";

const REMOTE = {
  name: "Remote roles",
  start: `CONSTRUCT { ${ex("alice")} ?p ?o } WHERE { ${ex("alice")} ?p ?o FILTER(?o = ${ex("bob")}) }`,
  expand:
    "CONSTRUCT { ?node ?p ?o } WHERE { SERVICE <http://slow.example.org/sparql> { ?node ?p ?o } }",
};
const REMOTE_START =
  "CONSTRUCT { ?s ?p ?o } WHERE { SERVICE <http://slow.example.org/sparql> { ?s ?p ?o } }";
const KNOWS = `${ex("alice")} <http://xmlns.com/foaf/0.1/knows> ${ex("bob")}`;
const ROLE = `${ex("alice")} ${ex("fedRole")} "remote-captain"`;

test.describe("graph lenses with SERVICE (desktop persona)", () => {
  test("refused off the allowlist; on it, late answers never change the graph", async ({
    page,
  }) => {
    const release = () =>
      page.evaluate(() =>
        (window as unknown as { __TAURI_RELEASE_HELD__: () => void }).__TAURI_RELEASE_HELD__(),
      );
    await openLensTool(page);
    await importLens(page, REMOTE);
    const start = page.locator("[data-lens-start]");
    await start.click();
    await expectGraph(page, [ex("alice"), ex("bob")], [KNOWS]);
    const alice = lensNode(page, ex("alice"));
    await alice.click();
    await expect(page.locator("[data-lens-error]")).toContainText("fail-closed");
    await expect(alice).toHaveAttribute("aria-expanded", "false");

    await page.locator('[data-tool="query"]').click();
    await page.locator("[data-federation-control]").click();
    await page.locator("[data-federation-input]").fill("slow.example.org");
    await page.locator("[data-federation-add]").click();
    await page.keyboard.press("Escape");
    await page.locator('[data-tool="graph-view"]').click();

    // Alice is selected already, so this opens her. The endpoint stays silent.
    await alice.click();
    await expect(alice).toHaveAttribute("aria-busy", "true");
    // Asking to close a node that is still opening stops it…
    await alice.click();
    await expect(alice).not.toHaveAttribute("aria-busy");
    // …and so do Stop and a new start.
    await alice.click();
    const stop = page.locator("[data-lens-view]").getByRole("button", { name: "Stop", exact: true });
    await stop.press("Enter");
    await expect(alice).not.toHaveAttribute("aria-busy");
    // It has nothing left to stop, but the keyboard focus stays on it.
    await expect(stop).toHaveAttribute("aria-disabled", "true");
    await expect(stop).toBeFocused();
    await alice.click();
    await start.click();
    await expect(alice).not.toHaveAttribute("aria-busy");
    await release();
    await expectGraph(page, [ex("alice"), ex("bob")], [KNOWS]);
    await expect(page.locator("[data-lens-error]")).toHaveCount(0);

    // An answer that is still wanted is drawn, however late.
    await alice.click();
    await expect(alice).toHaveAttribute("aria-busy", "true");
    await release();
    await expectGraph(page, [ex("alice"), ex("bob"), '"remote-captain"'], [KNOWS, ROLE]);

    const log = await readIpcLog(page);
    const queries = log.filter((e) => e.cmd === "query_service");
    expect(queries).toHaveLength(5);
    expect((queries[4].args as { query: string }).query).toContain(
      `VALUES ?node { ${ex("alice")} }`,
    );
    expect(log.filter((e) => e.cmd === "cancel_service_query")).toHaveLength(3);

    // Changed data ends what was running: its answer belongs to the old data.
    const bob = lensNode(page, ex("bob"));
    const drawn = [ex("alice"), ex("bob"), '"remote-captain"'];
    await bob.click();
    await expect(bob).toHaveAttribute("aria-busy", "true");
    await runInQueryTool(page, "DELETE WHERE { ?s ?p ?o }", "update");
    await page.locator('[data-tool="graph-view"]').click();
    await expect(page.locator("[data-lens-stale]")).toBeVisible();
    await release();
    await expect(bob).not.toHaveAttribute("aria-busy");
    await expect(bob).toHaveAttribute("aria-expanded", "false");
    await expectGraph(page, drawn, [KNOWS, ROLE]);

    // The same for a graph that was still being started.
    await importLens(page, { ...REMOTE, name: "Remote start", start: REMOTE_START });
    await start.click();
    await runInQueryTool(page, `INSERT DATA { ${KNOWS} }`, "update");
    await page.locator('[data-tool="graph-view"]').click();
    await release();
    await expect(page.locator("[data-lens-news]")).toHaveText(
      "Stopped, because the data changed. Press Start again.",
    );
    await expectGraph(page, [], []);
  });
});
