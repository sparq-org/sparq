// The pages of the site: the one list for the specs that visit all of them (surface-sweep.spec.ts
// and nightly/a11y-full-inventory.spec.ts). The guard tests in surface-sweep.spec.ts compare it
// with src/app/, so a page that is missing here fails the build.
import { expect, type Page } from "@playwright/test";

// ── Data-module imports (safe: no React/component deps, no ESM JSON imports) ───────────

// [SONNET-4.6] sq-ymr2e.8: papers.ts and specs.ts have no component imports and no
// ESM JSON imports — they are safe to load in a Node.js Playwright context.
import { PAPERS } from "../../src/data/papers";
import { SPECS } from "../../src/data/specs";

// ── Benchmark family keys (sourced from src/data/benchmarks.ts FAMILIES, guarded) ─────

// [SONNET-4.6] sq-ymr2e.8: benchmarks.ts uses `import data from "./benchmarks.generated.json"`
// which requires a `with { type: "json" }` attribute under Node.js 22 ESM — not present in
// the source (added for Next.js/webpack bundling compatibility). Import FAMILIES directly is
// not possible in the Playwright context without a shim. Instead, this constant is derived
// from benchmarks.ts FAMILIES[*].key and the guard test below reads benchmarks.ts source to
// detect any key drift, so the constant never silently diverges from the IA source of truth.
export const BENCHMARK_FAMILY_KEYS = [
  "sparql",
  "shacl",
  "geo",
  "fts",
  "vector",
  "reasoning",
  "core",
  "zk",
  "solid",
  "hdt",
  "update",
  "rsp",
  "genai",
  "gpu",
] as const;

// ── Surface deep-page constant (guarded against filesystem drift) ──────────────────────

// The 5 surface routes that keep a hand-built deep page at /surface/<slug>.
// Source: src/data/capabilities.ts DEEP_PAGE_SLUGS (not re-imported to avoid pulling in
// lucide-react via surfaces.ts). Guard test below asserts every slug has a page.tsx.
export const DEEP_SURFACE_SLUGS = [
  "sparql",
  "data-formats",
  "javascript-wasm",
  "shacl",
  "inference",
] as const;

// Surface slugs with their own folder but serving redirect stubs (not deep pages).
// Guard test ensures every surface folder is either here or in DEEP_SURFACE_SLUGS.
export const REDIRECT_STUB_SURFACE_SLUGS = [
  "federation",
  "full-text",
  "genai",
  "geosparql",
  "http-server",
  "mpc",
  "streaming-rsp",
  "vector",
  "zk",
] as const;

// ── Showcase constant (guarded against filesystem drift) ───────────────────────────────

export const SHOWCASE_SLUGS = [
  "mpc-100k",
  "solid-pairs",
  "verifiable-credentials",
] as const;

// ── Route table ───────────────────────────────────────────────────────────────────────

type Assertion = (page: Page) => Promise<void>;

export interface RouteEntry {
  /** Path relative to the baseURL /sparq/ — include trailing slash. */
  path: string;
  /** Human-readable name for the test title. */
  name: string;
  /** Per-surface key artifact assertion. */
  artifact?: Assertion;
}

// ── Static top-level routes ────────────────────────────────────────────────────────────

const STATIC_ROUTES: RouteEntry[] = [
  {
    path: "",
    name: "/ (home)",
    artifact: async (page) => {
      // Hero h1 — the gradient split headline (sq-vw3ax.11).
      await expect(
        page.getByRole("heading", { level: 1, name: /In this tab/i }),
      ).toBeVisible();
    },
  },
  {
    path: "capabilities/",
    name: "/capabilities",
    artifact: async (page) => {
      await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
    },
  },
  {
    path: "app/",
    name: "/app",
    artifact: async (page) => {
      await expect(page.getByRole("heading", { level: 1, name: "App" })).toBeVisible();
    },
  },
  {
    path: "download/",
    name: "/download",
    artifact: async (page) => {
      await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
    },
  },
  {
    path: "examples/",
    name: "/examples",
    artifact: async (page) => {
      await expect(
        page.getByRole("heading", { level: 1, name: "Examples" }),
      ).toBeVisible();
    },
  },
  // [SONNET-4.6] sq-yk2ho — 3 unlinked content routes added to inventory.
  // These pages exist in src/app/ and each render an h1, but were absent from
  // both e2e inventories before this PR.
  {
    path: "assurance/",
    name: "/assurance",
    artifact: async (page) => {
      // h1: "Assurance — how to check that sparq works"
      await expect(
        page.getByRole("heading", { level: 1, name: /Assurance/i }),
      ).toBeVisible();
    },
  },
  {
    path: "assurance/served-conformance/",
    name: "/assurance/served-conformance",
    artifact: async (page) => {
      // h1: "Served-surface SPARQL 1.1 Protocol conformance"
      await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
    },
  },
  {
    path: "dogfooding/",
    name: "/dogfooding",
    artifact: async (page) => {
      // h1: "Dogfooding sparq"
      await expect(
        page.getByRole("heading", { level: 1, name: /Dogfooding/i }),
      ).toBeVisible();
    },
  },
  ...["assurance/jsonld-conformance", "assurance/packages", "capabilities/shacl-forms", "compare", "deploy", "genai-retrieval"].map(
    (slug): RouteEntry => ({
      path: `${slug}/`,
      name: `/${slug}`,
      artifact: async (page) => {
        await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      },
    }),
  ),
];

/** Old addresses that only forward to another page. */
export const REDIRECTS = ["about/", "gui/", "showcase/zk-car-hire/", "try/"];

// ── Papers index + per-paper routes ───────────────────────────────────────────────────

export const PAPERS_ROUTES: RouteEntry[] = [
  {
    path: "papers/",
    name: "/papers (index)",
    artifact: async (page) => {
      // At least one "Read paper" link from a paper card must be present.
      await expect(
        page.getByRole("link", { name: /Read paper/i }).first(),
      ).toBeVisible();
    },
  },
  // Per-paper routes: slugs sourced from PAPERS (IA source of truth — papers.ts).
  ...PAPERS.map((p) => ({
    path: `papers/${p.slug}/`,
    name: `/papers/${p.slug}`,
    // Key artifact: the paper blurb is always rendered from the data module (NOT from the
    // generated HTML fragment), so this assertion holds whether or not build-papers has run.
    artifact: async (page: Page) => {
      // Use a stable, unique prefix of the blurb (first 60 chars).
      const blurbPrefix = p.blurb.slice(0, 60);
      await expect(
        page.getByText(blurbPrefix, { exact: false }).first(),
      ).toBeVisible();
    },
  })),
];

// ── Specs index + per-spec routes ─────────────────────────────────────────────────────

export const SPECS_ROUTES: RouteEntry[] = [
  {
    path: "specs/",
    name: "/specs (index)",
    artifact: async (page) => {
      // At least one spec card with a "Read draft" link.
      await expect(
        page.getByRole("link", { name: /Read draft/i }).first(),
      ).toBeVisible();
    },
  },
  // Per-spec routes: slugs sourced from SPECS (IA source of truth — specs.ts).
  ...SPECS.map((s) => ({
    path: `specs/${s.slug}/`,
    name: `/specs/${s.slug}`,
    // Key artifact: the spec blurb is always rendered from the data module.
    artifact: async (page: Page) => {
      const blurbPrefix = s.blurb.slice(0, 60);
      await expect(
        page.getByText(blurbPrefix, { exact: false }).first(),
      ).toBeVisible();
    },
  })),
];

// ── Benchmarks index + per-family routes ──────────────────────────────────────────────

const BENCHMARKS_ROUTES: RouteEntry[] = [
  {
    path: "benchmarks/",
    name: "/benchmarks (index)",
    artifact: async (page) => {
      await expect(
        page.getByRole("heading", { level: 1, name: "Benchmarks" }),
      ).toBeVisible();
    },
  },
  // Per-family routes: keys sourced from BENCHMARK_FAMILY_KEYS (guarded against drift below).
  ...BENCHMARK_FAMILY_KEYS.map((key) => ({
    path: `benchmarks/${key}/`,
    name: `/benchmarks/${key}`,
    artifact: async (page: Page) => {
      // Each type page renders an h1 with the family title (presence only, not the text).
      await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
    },
  })),
];

// ── Surface deep-page routes ───────────────────────────────────────────────────────────

const SURFACE_ROUTES: RouteEntry[] = DEEP_SURFACE_SLUGS.map((slug) => ({
  path: `surface/${slug}/`,
  name: `/surface/${slug}`,
  artifact: async (page: Page) => {
    // SurfaceContent always renders an h1 with the surface title.
    await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
  },
}));

// ── Showcase routes ────────────────────────────────────────────────────────────────────

const SHOWCASE_ROUTES: RouteEntry[] = SHOWCASE_SLUGS.map((slug) => ({
  path: `showcase/${slug}/`,
  name: `/showcase/${slug}`,
  artifact: async (page: Page) => {
    await expect(page.getByRole("heading", { level: 1 }).first()).toBeVisible();
  },
}));

// ── Complete route inventory ───────────────────────────────────────────────────────────

export const ALL_ROUTES: RouteEntry[] = [
  ...STATIC_ROUTES,
  ...PAPERS_ROUTES,
  ...SPECS_ROUTES,
  ...BENCHMARKS_ROUTES,
  ...SURFACE_ROUTES,
  ...SHOWCASE_ROUTES,
];
