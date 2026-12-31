// [SONNET-4.6] sq-izpab — NIGHTLY full-inventory AXE sweep: axe on EVERY site route in its
// default load state, at desktop and phone width (advisory, nightly lane only, never per-PR).
//
// WHAT IT GUARDS. The P1 interactive-surface axe harness (e2e/a11y.spec.ts) covers key UI
// states of the home hero + /download surfaces in their per-PR scan. This nightly companion
// extends coverage to EVERY route in the full site inventory — content pages (papers, specs,
// benchmarks, surfaces, showcases) that the per-PR scan intentionally omits for speed. Each
// route is loaded in its DEFAULT render state (no interaction required) and scanned with
// @axe-core/playwright pinned to the WCAG 2.1 A+AA rule tags.
//
// GATE SHAPE. Any finding fails, whatever its severity. No route had a moderate or minor one when
// this was set (#3132), so there is no list of allowed counts to keep, unlike a11y.spec.ts §3.1.
//
// NIGHTLY LANE. Lives in e2e/nightly/ — only the `nightly-a11y` Playwright project (defined
// only when SPARQ_NIGHTLY_A11Y=1, set by .github/workflows/nightly-full-sweep.yml) picks it
// up. The per-PR `chromium`/`firefox`/`webkit` projects all ignore e2e/nightly/, so the
// per-PR path is byte-unchanged.
//
// ENGINE-GATED STATE. The home:results state (WASM-computed) requires the lean wasm bundle.
// All other routes render in their default state without WASM and are unconditionally scanned.
// The nightly lane builds the bundle (site-visual.yml recipe), but the WASM_PRESENT guard lets
// this spec run in smoke mode (--list) and in any environment without the bundle.
//
// NON-VACUITY. A dedicated test injects an unlabelled icon-button and asserts axe catches it
// — if axe were silently disabled, every check above would pass vacuously. It also injects a
// moderate finding, so the gate cannot go back to the severe ones only.
//
// ROUTE INVENTORY. ALL_ROUTES (support/routes.ts), the same list as surface-sweep.spec.ts, whose
// guard tests compare it with src/app/.
//
// Design of record: research/web-gui-test-program.md §3.1 + §6.2.
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { AxeBuilder } from "@axe-core/playwright";
import { test, expect, gotoAppReady, expectRunnerState } from "../support";
import { WCAG_TAGS, formatViolations } from "../support/a11y";
import { ALL_ROUTES } from "../support/routes";
import type { Page } from "@playwright/test";

// ── WASM presence check (same as a11y.spec.ts) ───────────────────────────────────────────
const WASM_BUNDLE = fileURLToPath(new URL("../../public/wasm/sparq_wasm_bg.wasm", import.meta.url));
const WASM_PRESENT = existsSync(WASM_BUNDLE);

// ── Axe helper ────────────────────────────────────────────────────────────────────────────

/** Everything the WCAG 2.1 A+AA rules of axe find on the page. */
async function findViolations(page: Page) {
  return (await new AxeBuilder({ page }).withTags([...WCAG_TAGS]).analyze()).violations;
}

async function expectNoViolations(page: Page, routeName: string): Promise<void> {
  const violations = await findViolations(page);
  expect(
    violations,
    `\n[a11y-inventory ${routeName}] WCAG 2.1 AA violation(s):\n${formatViolations(violations)}\n`,
  ).toHaveLength(0);
}

// ── Parametrized full-inventory sweep ─────────────────────────────────────────────────────

for (const entry of ALL_ROUTES) {
  test(`[a11y-inventory] ${entry.name} — no WCAG 2.1 AA violations`, async ({ page }) => {
    await gotoAppReady(page, entry.path);
    await entry.artifact?.(page);
    await expectNoViolations(page, entry.name);
    // On a phone, code and tables scroll sideways that fit on a wide screen.
    await page.setViewportSize({ width: 390, height: 844 });
    await expectNoViolations(page, `${entry.name} (phone)`);
  });
}

// ── Engine-gated state: home:results (WASM-computed) ─────────────────────────────────────
// The per-PR a11y spec already covers home:results when WASM is present. This nightly entry
// adds it to the full-inventory scan. Skip when the lean wasm bundle is absent.
test("[a11y-inventory] / (home, WASM results state) — no WCAG 2.1 AA violations", async ({
  page,
}) => {
  test.skip(!WASM_PRESENT, "wasm bundle absent — home:results needs the in-tab engine (build with npm run sync-wasm)");
  await gotoAppReady(page, "");
  await page.getByRole("button", { name: /Run/ }).first().click();
  // [FABLE-5] sq-mcsbp — wait for the WASM-computed results state via the MAINTAINED
  // runner-state anchor (e2e/support/runner-state.ts → home:results = [data-hero-results-table]),
  // the same web-first waiter the passing per-PR a11y spec uses. The previous raw locator
  // [data-runner-surface='home'][data-runner-state='results'] never existed in the component,
  // so this test timed out ("element(s) not found") even though the engine reached results.
  await expectRunnerState(page, "home", "results");
  await expectNoViolations(page, "/ (home, WASM results)");
});

// ── Non-vacuity: the gate must CATCH a severe and a moderate finding ──────────────────────
// Mirrors the non-vacuity check in e2e/a11y.spec.ts. If axe were silently disabled, every test
// above would pass vacuously.
test("[a11y-inventory] harness non-vacuity — an unlabelled button and a language mismatch are caught", async ({
  page,
}) => {
  await gotoAppReady(page, "");
  await expectNoViolations(page, "/ (before the probes)");

  await page.evaluate(() => {
    const probe = document.createElement("div");
    probe.innerHTML =
      '<button type="button"><svg aria-hidden="true" width="16" height="16"></svg></button>';
    document.body.appendChild(probe);
    document.documentElement.setAttribute("xml:lang", "fr");
  });

  const found = (await findViolations(page)).map((v) => `${v.impact} ${v.id}`);
  expect(found.sort()).toEqual(["critical button-name", "moderate html-xml-lang-mismatch"]);
  await expect(expectNoViolations(page, "/ (with the probes)")).rejects.toThrow(/button-name/);
});
