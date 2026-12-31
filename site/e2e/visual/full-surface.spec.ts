// [SONNET-4.6] sq-ledny — NIGHTLY full-surface visual-regression specs beyond key layouts.
//
// WHAT IT GUARDS. The per-PR key-layouts spec (e2e/visual/key-layouts.spec.ts, sq-ymr2e.10)
// covers the home first fold (dark + light), /download cards, the mpc-100k showcase, and
// nav + palette-open overlay. This nightly companion extends visual regression to the rest
// of the site surface:
//   • Top-level content routes: /capabilities, /app, /examples
//   • Papers: /papers index + one representative per-paper page
//   • Specs: /specs index + one representative per-spec page
//   • Benchmarks: /benchmarks index + one representative per-family page
//   • Surface deep pages: /surface/sparql, data-formats, javascript-wasm, shacl, inference
//   • Showcase pages: /showcase/solid-pairs, verifiable-credentials, zk-car-hire (mpc-100k is
//     per-PR)
//
// ANTI-FLAKE DISCIPLINE. Every capture inherits the full determinism harness from the shared
// `test` (frozen clock, seeded random, animations-off, reducedMotion, hermetic network,
// pinned viewport, dark theme, UTC, en-US). On top of that each capture:
//   * waits for `document.fonts.ready` (font loading is async);
//   * waits for the app-shell hydration barrier (`data-app-ready`) via gotoAppReady;
//   * masks every `[data-vr-mask]` region (dynamic content: timing footers, release
//     version/size/sha strings) via the vrMasks() helper — "mask, don't chase".
//
// CONTAINER RULE. Same as key-layouts.spec.ts: these specs run ONLY inside the
// digest-pinned official Playwright container (SPARQ_VR=1, scripts/vr.sh). The visual-*
// projects are container-only by design; see e2e/visual/README.md.
//
// BASELINE GENERATION. The baselines for this spec ARE committed under baselines/<project>/.
// They can only be minted inside the pinned container: `npm run vr:update` (from site/, via
// scripts/vr.sh), or — with no local docker — the nightly's `refresh_visual_baselines` +
// `mode: full` dispatch, which re-mints in CI and uploads them as an artifact to review and
// commit. See e2e/visual/README.md § "No docker?" for the full baseline-update workflow.
//
// [SONNET-4.6] sq-hfd82 — DRIFT NOTE. This spec runs ONLY in the nightly (playwright.config.ts
// gates it behind SPARQ_NIGHTLY_VR), so a PR that restyles the app shell, adds a /capabilities
// tile, or edits a /surface page does not see its own pixel drift. The baselines therefore go
// stale between nightlies as a matter of course, and a red sweep here is far more often
// accumulated intentional change than a regression — read the uploaded diffs before assuming
// either. Data-driven regions must carry data-vr-mask instead ("mask, don't chase").
//
// Design of record: research/web-gui-test-program.md §4 + §6.2.
import type { Page } from "@playwright/test";

import { test, expect, gotoAppReady } from "../support";
import { PAPERS } from "../../src/data/papers";
import { SPECS } from "../../src/data/specs";

/** Every dynamic region opted into the mask convention (mirrors key-layouts.spec.ts). */
function vrMasks(page: Page) {
  return [page.locator("[data-vr-mask]")];
}

/** Deterministic capture barrier: all declared web fonts are loaded and applied. */
async function fontsReady(page: Page): Promise<void> {
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
}

// ── Top-level content routes ──────────────────────────────────────────────────────────────

test("capabilities page — card grid", async ({ page }) => {
  await gotoAppReady(page, "capabilities/");
  await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("capabilities.png", { mask: vrMasks(page) });
});

test("app page — hosted GUI link", async ({ page }) => {
  await gotoAppReady(page, "app/");
  await expect(page.getByRole("heading", { level: 1, name: /App/i })).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("app.png", { mask: vrMasks(page) });
});

test("examples page — examples listing", async ({ page }) => {
  await gotoAppReady(page, "examples/");
  await expect(page.getByRole("heading", { level: 1, name: /Examples/i })).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("examples.png", { mask: vrMasks(page) });
});

// ── Papers ────────────────────────────────────────────────────────────────────────────────

test("papers index — card list", async ({ page }) => {
  await gotoAppReady(page, "papers/");
  // At least one "Read paper" link confirms the cards rendered.
  await expect(page.getByRole("link", { name: /Read paper/i }).first()).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("papers-index.png", { mask: vrMasks(page) });
});

// Representative per-paper page: first paper in the registry (deterministic, data-driven).
// The paper blurb is always server-rendered from the data module, so the card is visible
// even without the Typst-built HTML fragment (which the nightly lane builds).
test("papers — first paper page", async ({ page }, testInfo) => {
  // Skip if the paper registry is unexpectedly empty (guard against a broken state).
  if (PAPERS.length === 0) {
    testInfo.skip();
    return;
  }
  const paper = PAPERS[0];
  await gotoAppReady(page, `papers/${paper.slug}/`);
  // Wait for the blurb (always rendered, from the data module).
  await expect(
    page.getByText(paper.blurb.slice(0, 60), { exact: false }).first(),
  ).toBeVisible({ timeout: 20_000 });
  await fontsReady(page);
  await expect(page).toHaveScreenshot(`papers-${paper.slug}.png`, { mask: vrMasks(page) });
});

// ── Specs ─────────────────────────────────────────────────────────────────────────────────

test("specs index — card list", async ({ page }) => {
  await gotoAppReady(page, "specs/");
  await expect(page.getByRole("link", { name: /Read draft/i }).first()).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("specs-index.png", { mask: vrMasks(page) });
});

// Representative per-spec page: first spec in the registry.
test("specs — first spec page", async ({ page }, testInfo) => {
  if (SPECS.length === 0) {
    testInfo.skip();
    return;
  }
  const spec = SPECS[0];
  await gotoAppReady(page, `specs/${spec.slug}/`);
  await expect(
    page.getByText(spec.blurb.slice(0, 60), { exact: false }).first(),
  ).toBeVisible({ timeout: 20_000 });
  await fontsReady(page);
  await expect(page).toHaveScreenshot(`specs-${spec.slug}.png`, { mask: vrMasks(page) });
});

// ── Benchmarks ────────────────────────────────────────────────────────────────────────────
// The numbers and counts come from the stored benchmark copy, so they are masked.

test("benchmarks index — family cards", async ({ page }) => {
  await gotoAppReady(page, "benchmarks/");
  await expect(page.getByRole("heading", { level: 1, name: /Benchmarks/i })).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("benchmarks-index.png", { mask: vrMasks(page) });
});

// Representative family page: the one with the most suites.
test("benchmarks — SPARQL family page", async ({ page }) => {
  await gotoAppReady(page, "benchmarks/sparql/");
  const heading = page.getByRole("heading", { level: 1, name: /SPARQL/ });
  await expect(heading).toBeVisible();
  await fontsReady(page);
  // On a phone the list of families fills the first screen; the page itself is below it.
  await heading.evaluate((el) => {
    el.style.scrollMarginTop = "96px"; // clear of the sticky header
    el.scrollIntoView();
  });
  await expect(page).toHaveScreenshot("benchmarks-sparql.png", { mask: vrMasks(page) });
});

// ── Surface deep pages ────────────────────────────────────────────────────────────────────

for (const slug of ["sparql", "data-formats", "javascript-wasm", "shacl", "inference"] as const) {
  test(`surface deep page — /surface/${slug}`, async ({ page }) => {
    await gotoAppReady(page, `surface/${slug}/`);
    await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
    // The playgrounds load their engine when the page opens. Until then the state badge, the
    // width of its mask and the buttons differ, so a capture has to wait for the ready state.
    if (slug !== "sparql") {
      await expect(page.getByText(/(Engine|Reasoner) ready$/)).toBeVisible();
    }
    await fontsReady(page);
    await expect(page).toHaveScreenshot(`surface-${slug}.png`, { mask: vrMasks(page) });
  });
}

// ── Showcase pages ────────────────────────────────────────────────────────────────────────
// mpc-100k is covered by key-layouts.spec.ts (per-PR).

test("showcase — solid-pairs (pre-interaction idle state)", async ({ page }) => {
  // The solid-pairs demo starts in idle state (no auto-run on mount). The pre-interaction
  // render (header, query editor, selector dropdowns, Run button) is static.
  await gotoAppReady(page, "showcase/solid-pairs/");
  await expect(page.getByRole("heading", { name: /Solid.*pair/i }).first()).toBeVisible();
  await fontsReady(page);
  await expect(page).toHaveScreenshot("showcase-solid-pairs.png", { mask: vrMasks(page) });
});

test("showcase — verifiable-credentials (pre-interaction idle state)", async ({ page }) => {
  // The workbench parses its two sample credentials when the page opens. One is JSON-LD, which
  // only the published bundle (js `build:wasm`) can parse: the lean one shows an error instead.
  await gotoAppReady(page, "showcase/verifiable-credentials/");
  await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
  await expect(page.locator("[data-vc-cred]").getByText(/^sample · [1-9]\d* triples$/)).toHaveCount(2);
  await fontsReady(page);
  await expect(page).toHaveScreenshot(
    "showcase-verifiable-credentials.png",
    { mask: vrMasks(page) },
  );
});

test.describe("zk-car-hire", () => {
  // A request that the service worker repeats would get past the route below.
  test.use({ serviceWorkers: "block" });

  test("showcase — zk-car-hire (prover still loading)", async ({ page }) => {
    // The prover starts by itself and needs a download from outside. Without its circuit it stays
    // in the state that a visitor sees first.
    await page.route("**/zk/filter_int_d2.json", () => {});
    await gotoAppReady(page, "showcase/zk-car-hire/");
    await expect(page.locator('[data-prover="warming"]')).toBeVisible();
    await fontsReady(page);
    await expect(page).toHaveScreenshot("showcase-zk-car-hire.png", { mask: vrMasks(page) });
  });
});
