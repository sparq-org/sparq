// [FABLE-5] sq-ixc3.16 — Streaming tool WORKSPACE FEED: a tumbling-window RSP-QL query over
// data brought into the live workspace store, closed purely by workspace updates.
//
// Browser persona (*.web.spec.ts): no Tauri mock; the in-tab WASM engine carries everything.
//
// NON-VACUOUS by construction (same probe discipline as streaming-tool.web.spec.ts): the spec
// first PROBES whether this build ships the W-rsp bundle and then REQUIRES the matching panel
// state — bundle served → the feed MUST stream and the window value MUST be the engine's real
// aggregate; bundle absent → the honest unavailable state.
//
// Happy-path physics (logical time only — one tick per workspace-update batch):
// tumbling window range=step=2 over SELECT (AVG(?v) AS ?avg) WHERE { ?s <http://ex/reading> ?v }.
//   tick 0 — INSERT DATA { 10, 20 }   (one update = one batch = one tick; both readings @0)
//   tick 1 — INSERT DATA { 30 }       (inside [0,2); nothing closes: max_delay=0, watermark 1)
//   tick 2 — INSERT DATA { 50 }       (arrival @2 closes [0,2) → AVG(10,20,30) = 20, "20.0")
// The exact aggregate is asserted: it proves the number came out of the live engine fed by the
// WORKSPACE (the Streaming tab is hidden, not unmounted, while the Query tab runs the INSERTs).
//
// New stable selectors (declared in streaming-tool.tsx):
//   [data-rsp-config-range] / [data-rsp-config-step]  — window spec inputs
//   [data-rsp-apply]        — Register (re-register the continuous query)
//   [data-rsp-applied]      — the applied-config echo line
//   [data-rsp-feed-toggle]  — workspace feed on/off
//   [data-rsp-feed-status]  — live feed accounting (tick count, triples streamed)
//   [data-status-stream]    — the status-bar chip of a running feed (stream-feed.tsx)
//
// Determinism rules: NO waitForTimeout; web-first assertions; logical timestamps only.

import { webTest as test, webExpect as expect } from "../support/index.ts";

/** Set the SPARQL editor value via the native setter + input event (React-controlled textarea). */
async function setEditorValue(
  page: import("@playwright/test").Page,
  value: string,
): Promise<void> {
  await page.evaluate((text) => {
    const el = document.querySelector<HTMLTextAreaElement>("#repl-query");
    if (!el) throw new Error("Editor textarea #repl-query not found");
    const setter = Object.getOwnPropertyDescriptor(
      window.HTMLTextAreaElement.prototype,
      "value",
    )?.set;
    if (!setter) throw new Error("Could not access native value setter");
    setter.call(el, text);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  }, value);
}

/** Run one INSERT DATA batch from the Query tab (one update = one feed tick). */
async function insertReadings(
  page: import("@playwright/test").Page,
  triples: string,
): Promise<void> {
  await page.locator('[data-tool="query"]').click();
  await setEditorValue(page, `INSERT DATA { ${triples} }`);
  await page.getByRole("button", { name: "Run query" }).click();
  await expect(page.locator('[data-result-kind="update"]')).toBeVisible();
}

test.describe("streaming-tool workspace feed", () => {
  test("tumbling-window RSP query closes over workspace updates (or honest unavailable)", async ({
    page,
  }) => {
    // Probe the served export for the W-rsp bundle — decides the REQUIRED panel state.
    const probe = await page.request.get("/wasm/rsp/sparq_rsp_wasm.js");
    const bundleServed = probe.ok();

    await page.locator('[data-tool="streaming"]').click();
    const statusEl = page.locator("[data-rsp-status]");
    await expect(statusEl).toBeVisible();

    if (!bundleServed) {
      // INVARIANT: without the bundle the tool degrades honestly — never a canned replay.
      await expect(page.locator('[data-rsp-status="unavailable"]')).toBeVisible();
      await expect(page.locator("[data-rsp-window-item]")).toHaveCount(0);
      return;
    }

    // Bundle served ⇒ the panel MUST come up live.
    await expect(page.locator('[data-rsp-status="ready"]')).toBeVisible();

    // ── Register a tumbling range=step=2 window (default AVG-of-readings query) ───────────
    await page.locator("[data-rsp-config-range]").fill("2");
    await page.locator("[data-rsp-config-step]").fill("2");
    await page.locator("[data-rsp-apply]").click();
    await expect(page.locator("[data-rsp-applied]")).toContainText(
      "Tumbling window — range=2, step=2",
    );

    // ── Enable the workspace feed (baseline = current store; only NEW triples stream) ─────
    await page.locator("[data-rsp-feed-toggle]").click();
    await expect(page.locator("[data-rsp-feed-status]")).toContainText("tick 0");

    // ── tick 0: one update batch carrying TWO readings ─────────────────────────────────────
    await insertReadings(
      page,
      "<http://ex/feed-a> <http://ex/reading> 10 . <http://ex/feed-b> <http://ex/reading> 20 .",
    );
    // The hidden (not unmounted) Streaming panel consumed the update as one tick.
    await page.locator('[data-tool="streaming"]').click();
    await expect(page.locator("[data-rsp-feed-status]")).toContainText("tick 1");
    await expect(page.locator("[data-rsp-feed-status]")).toContainText("2 triples streamed");
    // Both arrivals are inside the still-open [0,2): nothing has closed.
    await expect(page.locator("[data-rsp-window-item]")).toHaveCount(0);

    // ── tick 1: still inside [0,2) (max_delay=0 ⇒ watermark 1 < 2) ────────────────────────
    await insertReadings(page, "<http://ex/feed-c> <http://ex/reading> 30 .");

    // ── tick 2: the arrival @2 closes [0,2) — REAL engine output AVG(10,20,30)=20 ─────────
    await insertReadings(page, "<http://ex/feed-d> <http://ex/reading> 50 .");

    await page.locator('[data-tool="streaming"]').click();
    const windowItem = page.locator("[data-rsp-window-item]");
    await expect(windowItem).toHaveCount(1);
    await expect(windowItem).toContainText("Window [0, 2)");
    // Exact aggregate (xsd:decimal → "20.0"): proves the value came from the live engine fed
    // by workspace updates, not a stub. The reading @2 (50) is in the OPEN [2,4) window and
    // must NOT contaminate the closed one.
    await expect(windowItem.locator("td")).toHaveText(/^"20(\.0)?"\^\^/);
    await expect(page.locator("[data-rsp-feed-status]")).toContainText("4 triples streamed");
  });

  /** Open the panel and register `COUNT` over one-tick windows; `false` without the bundle. */
  async function registerCount(page: import("@playwright/test").Page): Promise<boolean> {
    const bundleServed = (await page.request.get("/wasm/rsp/sparq_rsp_wasm.js")).ok();
    await page.locator('[data-tool="streaming"]').click();
    if (!bundleServed) {
      await expect(page.locator('[data-rsp-status="unavailable"]')).toBeVisible();
      return false;
    }
    await expect(page.locator('[data-rsp-status="ready"]')).toBeVisible();
    await page
      .locator("[data-rsp-config-sparql]")
      .fill("SELECT (COUNT(?v) AS ?n) WHERE { ?s <http://ex/reading> ?v }");
    await page.locator("[data-rsp-config-range]").fill("1");
    await page.locator("[data-rsp-config-step]").fill("1");
    await page.locator("[data-rsp-apply]").click();
    await expect(page.locator("[data-rsp-applied]")).toContainText("range=1, step=1");
    await page.locator("[data-rsp-feed-toggle]").click();
    await expect(page.locator("[data-status-stream]")).toContainText("tick 0");
    return true;
  }

  async function closeStreamingTab(page: import("@playwright/test").Page) {
    await page.getByRole("tab", { name: /Streaming/ }).hover();
    await page.locator('[data-close-tab="streaming"]').click();
    await expect(page.locator('[data-tab="streaming"]')).toHaveCount(0);
  }

  test("the stream keeps consuming after its tab is closed, and stops from the status bar", async ({
    page,
  }) => {
    if (!(await registerCount(page))) return;
    await closeStreamingTab(page);
    const chip = page.locator("[data-status-stream]");
    await expect(chip).toBeVisible();

    await insertReadings(page, "<http://ex/a> <http://ex/reading> 1 . <http://ex/b> <http://ex/reading> 2 .");
    await insertReadings(page, "<http://ex/c> <http://ex/reading> 3 .");
    await expect(chip).toContainText("tick 2 · 3 triples streamed");

    // The chip re-opens the tab on the same query, with the window that closed meanwhile.
    await chip.getByRole("button", { name: /^Open the Streaming tool, stream:/ }).click();
    await expect(page.locator("[data-rsp-config-sparql]")).toHaveValue(/COUNT/);
    await expect(page.locator("[data-rsp-window-item]")).toHaveCount(1);
    await expect(page.locator("[data-rsp-window-item] td")).toHaveText('"2"^^xsd:integer');

    await closeStreamingTab(page);
    await chip.getByRole("button", { name: "Stop the workspace stream" }).click();
    await expect(chip).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Status bar" })).toBeFocused();
    // Stopped for good: the next visit starts from a fresh query.
    await page.locator('[data-tool="streaming"]').click();
    await expect(page.locator("[data-rsp-feed-toggle]")).toHaveAttribute("aria-pressed", "false");
    await expect(page.locator("[data-rsp-window-item]")).toHaveCount(0);
  });

  test("a very large import streams completely, as one tick, ahead of the next update", async ({
    page,
  }) => {
    if (!(await registerCount(page))) return;
    const readings = 12_000;
    await page.locator('[data-import-trigger="rail"]').click();
    const drawer = page.locator("[data-import-drawer]");
    await drawer.locator('[data-import-tab="file"]').click();
    await drawer.locator("[data-web-file-input]").setInputFiles({
      name: "readings.nt",
      mimeType: "application/n-triples",
      buffer: Buffer.from(
        Array.from({ length: readings }, (_, i) => `<http://ex/r${i}> <http://ex/reading> "${i}" .\n`).join(""),
      ),
    });
    await drawer.getByRole("button", { name: /^Import/ }).click();
    await expect(drawer.locator('[data-import-feedback="ok"]')).toBeVisible();
    await page.getByRole("button", { name: "Close import drawer" }).click();

    await insertReadings(page, "<http://ex/next> <http://ex/reading> 1 .");
    await page.locator('[data-tool="streaming"]').click();
    await expect(page.locator("[data-rsp-feed-status]")).toHaveText("tick 2 · 12,001 triples streamed");
    // The window holds the whole import and nothing of the update that followed it.
    await expect(page.locator("[data-rsp-window-item] td")).toHaveText(`"${readings}"^^xsd:integer`);
  });

  test("the status bar keeps its figures in view next to a stream and an import", async ({
    page,
  }) => {
    if (!(await registerCount(page))) return;
    await page.evaluate(() => {
      const fetchForReal = window.fetch;
      const body = new ReadableStream<Uint8Array>({
        start: (controller) => controller.enqueue(new Uint8Array(400).fill(10)),
      });
      window.fetch = (input, init) =>
        String(input).endsWith("/a-document-with-a-long-name.nt")
          ? Promise.resolve(new Response(body, { headers: { "content-length": "1000" } }))
          : fetchForReal(input, init);
    });
    await page.locator('[data-import-trigger="rail"]').click();
    const drawer = page.locator("[data-import-drawer]");
    await drawer.locator('[data-import-tab="url"]').click();
    await drawer.locator('input[type="url"]').fill("http://localhost/a-document-with-a-long-name.nt");
    await drawer.getByRole("button", { name: /^Import/ }).click();
    const footer = page.locator("footer");
    await expect(footer.locator("[data-ingest-step]")).toContainText(/40% · about .* left/);
    await page.getByRole("button", { name: "Close import drawer" }).click();
    for (const width of [1280, 1024]) {
      await page.setViewportSize({ width, height: 720 });
      await expect(footer.locator("[data-status-disk]")).toBeInViewport({ ratio: 1 });
      await expect(footer.getByRole("button", { name: "Stop the workspace stream" })).toBeInViewport({
        ratio: 1,
      });
    }
  });

  test("switching workspace ends the stream", async ({ page }) => {
    if (!(await registerCount(page))) return;
    await page.locator("[data-workspace-trigger]").click();
    await page.locator("[data-workspace-new]").click();
    await page.locator("[data-workspace-create-input]").fill("other");
    await page.keyboard.press("Enter");
    await expect(page.locator("[data-status-stream]")).toHaveCount(0);
    // The open panel now belongs to the new workspace, with its own idle query.
    await expect(page.locator('[data-rsp-status="ready"]')).toBeVisible();
    await expect(page.locator("[data-rsp-feed-toggle]")).toHaveAttribute("aria-pressed", "false");
    await expect(page.locator("[data-rsp-applied]")).toContainText("range=60, step=60");
  });
});
