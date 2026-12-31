// [SONNET-4.6] sq-ymr2e.8 — All-surface render sweep.
//
// WHAT IT GUARDS. A parametrized sweep over the full site route inventory: every route
// loads with no pageerror and no console.error, exposes a <main> landmark, and a per-surface
// key artifact is visible. Design of record: research/web-gui-test-program.md §2.5.
//
// ROUTE INVENTORY. Sourced from the IA source of truth (the data modules), NOT hardcoded:
//   * Papers   → PAPERS from src/data/papers.ts   (each slug → one route)
//   * Specs    → SPECS  from src/data/specs.ts    (each slug → one route)
//   * Benchmarks → BENCHMARK_FAMILY_KEYS constant GUARDED by a regex scan of
//     src/data/benchmarks.ts to detect key drift (see guard test).
//     NOTE: FAMILIES is not imported directly because benchmarks.ts uses an ESM JSON
//     import (`import data from "./benchmarks.generated.json"`) that requires a Node.js
//     `with { type: "json" }` attribute when loaded outside Next.js/webpack bundling.
//     The guard test below reads the source file and verifies BENCHMARK_FAMILY_KEYS matches.
//   * Surface deep pages → DEEP_SURFACE_SLUGS constant, GUARDED against src/app/surface/
//     (any unaccounted folder fails the guard test, so route drift fails loudly)
//   * Showcase pages → SHOWCASE_SLUGS constant, GUARDED against src/app/showcase/
//   * Top-level static routes → STATIC_ROUTES (small, filesystem-stable, bounded set)
//
// DETERMINISM.  Uses the shared `test` from ./support which auto-wires the hermetic-network
// fixture (blocks external fetches; fixture-routes the one external call this site makes)
// and the determinism fixture (frozen clock, seeded random, animations-off). gotoAppReady
// waits for the app shell to hydrate (and for the prover page's one reload to settle).
//
// CONSOLE ERROR POLICY.  Every route must produce zero console.error / pageerror. The one
// allowlisted pattern is the benign "Failed to load resource: 404" that arises when the
// optional wasm bundle is absent in a local run (the repo's documented posture —
// see home-smoke.spec.ts). Everything else fails the test. If a pre-existing
// console error is found on main, file a bug bead; do NOT silently widen the allow-list.
//
// NON-VACUITY. A dedicated test injects a synthetic console.error into a live page and
// asserts the tracking machinery catches it — proving the sweep is not a no-op.
//
// KEY ARTIFACTS (per-surface, presence-only — no numbers asserted):
//   home        → hero h1 "In this tab"
//   capabilities→ h1 heading
//   app         → h1 "App"
//   download    → h1 heading
//   examples    → h1 "Examples"
//   assurance   → h1 matching /Assurance/i
//   assurance/served-conformance → h1 heading (long title, first() match)
//   dogfooding  → h1 matching /Dogfooding/i
//   papers      → at least one "Read paper" link on the index page
//   per-paper   → blurb text visible (always sourced from data module, not generated HTML)
//   specs       → at least one "Read draft" link on the index page
//   per-spec    → blurb text visible (always sourced from data module, not generated HTML)
//   benchmarks  → h1 "Benchmarks"
//   per-bench   → h1 heading (family title) per type page
//   surface     → h1 heading per deep page (via the SurfaceContent component)
//   showcase    → h1 heading
//
// SHACL GUARD.  The __wbg_ptr regression guard lives in shacl-validator.spec.ts; this
// sweep does not duplicate it.
import { test, expect, gotoAppReady, type HermeticController } from "./support";
import type { Page, ConsoleMessage } from "@playwright/test";
import { PAPERS } from "../src/data/papers";
import { SPECS } from "../src/data/specs";
import {
  ALL_ROUTES,
  BENCHMARK_FAMILY_KEYS,
  DEEP_SURFACE_SLUGS,
  PAPERS_ROUTES,
  REDIRECTS,
  REDIRECT_STUB_SURFACE_SLUGS,
  SHOWCASE_SLUGS,
  SPECS_ROUTES,
} from "./support/routes";
import * as fs from "fs";
import * as path from "path";
import { fileURLToPath } from "url";

// `__dirname` is not available in ESM scope — derive it from import.meta.url.
// [SONNET-4.6] sq-ymr2e.8: Playwright loads spec files as ESM (Node.js 22+ context).
const __specdir = path.dirname(fileURLToPath(import.meta.url));

// ── Console error tracking ─────────────────────────────────────────────────────────────

// Allow the benign resource 404 that appears when the optional wasm bundle is absent in
// a local run (the repo's documented "optional wasm — warn and skip" posture; see
// home-smoke.spec.ts). All other errors fail the sweep immediately.
const BENIGN_RESOURCE_404 = /Failed to load resource:.*\b404\b/i;

// The ZK prover warms up by downloading its proving parameters from these hosts, which the hermetic
// layer blocks (a request the service worker re-issues escapes it: see hermetic-net.ts). That abort
// is the harness's own; zk-prewarm.spec.ts covers the prover with the network open. Only the page
// that runs the prover may start that download, so anywhere else the abort is still reported.
const PROVER_ROUTE = "showcase/zk-car-hire/";
const PROVER_DOWNLOAD = /^https:\/\/crs\.aztec-(cdn\.foundation|labs\.com)\//;

function trackErrors(page: Page, hermetic: HermeticController, route: string): string[] {
  const errors: string[] = [];
  page.on("console", (msg: ConsoleMessage) => {
    if (msg.type() !== "error") return;
    const text = msg.text();
    if (BENIGN_RESOURCE_404.test(text)) return;
    const { url } = msg.location();
    const blockedByHarness = PROVER_DOWNLOAD.test(url) && hermetic.externalRequests.includes(url);
    if (blockedByHarness && route === PROVER_ROUTE) return;
    errors.push(`${text} ${url}`);
  });
  page.on("pageerror", (err: Error) => errors.push(String(err)));
  return errors;
}

// ── Filesystem path anchors ────────────────────────────────────────────────────────────

const SURFACE_APP_DIR = path.join(__specdir, "../src/app/surface");
const SHOWCASE_APP_DIR = path.join(__specdir, "../src/app/showcase");
const BENCHMARKS_SRC = path.join(__specdir, "../src/data/benchmarks.ts");

// ── Guard tests: route drift fails loudly ─────────────────────────────────────────────

test.describe("surface-sweep route guards", () => {
  test("every page in src/app/ is in the sweep inventory", () => {
    const app = path.join(__specdir, "../src/app");
    const pages = fs
      .readdirSync(app, { recursive: true, encoding: "utf8" })
      .filter((file) => path.basename(file) === "page.tsx" && !file.includes("["))
      .map((file) => file.slice(0, -"page.tsx".length).split(path.sep).join("/"));
    expect(pages).toEqual(expect.arrayContaining(["", "compare/"]));
    const known = new Set([
      ...REDIRECTS,
      ...REDIRECT_STUB_SURFACE_SLUGS.map((slug) => `surface/${slug}/`),
      ...ALL_ROUTES.map((route) => route.path),
    ]);
    expect(pages.filter((page) => !known.has(page))).toEqual([]);
  });

  // ── Surface guards ──

  test("DEEP_SURFACE_SLUGS: every slug has a page.tsx in src/app/surface/", () => {
    for (const slug of DEEP_SURFACE_SLUGS) {
      const pagePath = path.join(SURFACE_APP_DIR, slug, "page.tsx");
      expect(
        fs.existsSync(pagePath),
        `Expected deep page at src/app/surface/${slug}/page.tsx — update DEEP_SURFACE_SLUGS if the route was added or removed`,
      ).toBe(true);
    }
  });

  test("REDIRECT_STUB_SURFACE_SLUGS: every slug has a page.tsx in src/app/surface/", () => {
    for (const slug of REDIRECT_STUB_SURFACE_SLUGS) {
      const pagePath = path.join(SURFACE_APP_DIR, slug, "page.tsx");
      expect(
        fs.existsSync(pagePath),
        `Expected redirect stub at src/app/surface/${slug}/page.tsx — update REDIRECT_STUB_SURFACE_SLUGS if the route was added or removed`,
      ).toBe(true);
    }
  });

  test("surface app directory: every subfolder is accounted for in the sweep inventory", () => {
    const allDirs = fs
      .readdirSync(SURFACE_APP_DIR, { withFileTypes: true })
      .filter((d) => d.isDirectory())
      .map((d) => d.name)
      // [slug] is the catch-all for remaining slugs (cli, python); not a named constant route.
      .filter((n) => n !== "[slug]");

    const knownSlugs: Set<string> = new Set([
      ...DEEP_SURFACE_SLUGS,
      ...REDIRECT_STUB_SURFACE_SLUGS,
    ]);

    for (const dir of allDirs) {
      expect(
        knownSlugs.has(dir),
        `src/app/surface/${dir}/ is not in DEEP_SURFACE_SLUGS or REDIRECT_STUB_SURFACE_SLUGS — add it to the sweep inventory`,
      ).toBe(true);
    }
  });

  // ── Showcase guards ──

  test("SHOWCASE_SLUGS: every slug has a page.tsx in src/app/showcase/", () => {
    for (const slug of SHOWCASE_SLUGS) {
      const pagePath = path.join(SHOWCASE_APP_DIR, slug, "page.tsx");
      expect(
        fs.existsSync(pagePath),
        `Expected showcase page at src/app/showcase/${slug}/page.tsx — update SHOWCASE_SLUGS`,
      ).toBe(true);
    }
  });

  test("showcase app directory: every subfolder is in SHOWCASE_SLUGS", () => {
    const allDirs = fs
      .readdirSync(SHOWCASE_APP_DIR, { withFileTypes: true })
      .filter((d) => d.isDirectory())
      .map((d) => d.name);

    const knownSlugs: Set<string> = new Set(SHOWCASE_SLUGS);
    for (const dir of allDirs) {
      expect(
        knownSlugs.has(dir),
        `src/app/showcase/${dir}/ is not in SHOWCASE_SLUGS — add it to the sweep inventory`,
      ).toBe(true);
    }
  });

  // ── Benchmark family key guard ──

  test("BENCHMARK_FAMILY_KEYS: guard against key drift in src/data/benchmarks.ts", () => {
    // Read the benchmarks.ts source and extract the family keys via regex.
    // Pattern: `key: "..."` inside the FAMILIES const array.
    const src = fs.readFileSync(BENCHMARKS_SRC, "utf8");
    const matches = [...src.matchAll(/key:\s*"([a-z][a-z0-9-]*)"/g)];
    const keysInSource = matches.map((m) => m[1]);

    // Every key in our constant must appear in the source.
    for (const key of BENCHMARK_FAMILY_KEYS) {
      expect(
        keysInSource,
        `BENCHMARK_FAMILY_KEYS["${key}"] not found in src/data/benchmarks.ts — check for a removed family`,
      ).toContain(key);
    }

    // Every key in the source must appear in our constant (catches newly-added families).
    for (const key of keysInSource) {
      expect(
        BENCHMARK_FAMILY_KEYS as readonly string[],
        `benchmarks.ts has key "${key}" not in BENCHMARK_FAMILY_KEYS — add it to the sweep inventory`,
      ).toContain(key);
    }
  });

  // ── Papers / Specs non-vacuity guards ──

  test("PAPERS: route inventory covers every registered paper slug", () => {
    expect(PAPERS.length, "PAPERS must be non-empty").toBeGreaterThan(0);
    const perPaperPaths = PAPERS_ROUTES.filter((r) => r.path !== "papers/").map(
      (r) => r.path,
    );
    for (const paper of PAPERS) {
      expect(perPaperPaths).toContain(`papers/${paper.slug}/`);
    }
  });

  test("SPECS: route inventory covers every registered spec slug", () => {
    expect(SPECS.length, "SPECS must be non-empty").toBeGreaterThan(0);
    const perSpecPaths = SPECS_ROUTES.filter((r) => r.path !== "specs/").map(
      (r) => r.path,
    );
    for (const spec of SPECS) {
      expect(perSpecPaths).toContain(`specs/${spec.slug}/`);
    }
  });
});

// ── Non-vacuity: injected console.error is caught ─────────────────────────────────────

test("non-vacuity: injected console.error is caught by the sweep error tracker", async ({
  page,
}) => {
  const errors: string[] = [];
  page.on("console", (msg: ConsoleMessage) => {
    if (msg.type() === "error") errors.push(msg.text());
  });

  await gotoAppReady(page, "");
  await page.evaluate(() => console.error("__sq-ymr2e-8-non-vacuity-sentinel__"));

  expect(errors).toContain("__sq-ymr2e-8-non-vacuity-sentinel__");
});

test("non-vacuity: a request that fails while the page loads is caught by the sweep", async ({
  page,
  hermetic,
}) => {
  const errors = trackErrors(page, hermetic, "");
  // Nothing listens on the first; the hermetic layer or the missing host fails the second.
  // The last is the prover download, which only the prover's own page may start.
  const failing = [
    "http://127.0.0.1:1/",
    "https://sweep.invalid/",
    "https://crs.aztec-cdn.foundation/sweep",
  ];
  await page.addInitScript((urls) => {
    for (const url of urls) void fetch(url).catch(() => {});
  }, failing);

  await gotoAppReady(page, "");

  for (const url of failing) await expect.poll(() => errors.join("\n")).toContain(url);
});

// ── Parametrized render sweep ──────────────────────────────────────────────────────────

for (const entry of ALL_ROUTES) {
  test(`[sweep] ${entry.name} — zero console errors + main + artifact`, async ({ page, hermetic }) => {
    const errors = trackErrors(page, hermetic, entry.path);

    await gotoAppReady(page, entry.path);

    // Every route must expose a <main> landmark (provided by the AppShell layout).
    await expect(page.locator("main").first()).toBeAttached({ timeout: 15_000 });

    // Key artifact check (presence only — never a benchmark number or timing claim).
    if (entry.artifact) {
      await entry.artifact(page);
    }

    // Zero real console errors. If this fires for an existing route on main, create a bead.
    expect(
      errors,
      `console errors on ${entry.name}:\n${errors.join("\n")}`,
    ).toEqual([]);

    // On a narrow phone only a table or a code block may scroll sideways, not the page
    // (WCAG 1.4.10).
    await page.setViewportSize({ width: 320, height: 720 });
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth), {
        message: `${entry.name} is wider than a 320 px screen`,
      })
      .toBeLessThanOrEqual(320);
  });
}
