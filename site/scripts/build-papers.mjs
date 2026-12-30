// [OPUS-4.8] sq-gum8 — the paper-factory build step.
//
// For every paper registered in src/data/papers.ts, this:
//   1. checks the sources and resolves src/data/paper-evidence.json into the
//      same generated file the site imports, then
//   2. compiles the paper's .typ to BOTH a PDF (public/papers/<slug>.pdf — the download)
//      and a semantic HTML fragment (src/generated/papers/<slug>.html — the in-site render),
//      injecting the SAME evidence JSON via `--input data=...` so the two artifacts cannot
//      show different numbers.
//
// It is wired into `prebuild` (after sync-benchmarks) so `next build` always regenerates the
// papers against fresh data, and into `dev`. The typst binary is resolved from PATH or
// ~/.local/bin or ~/.cargo/bin; CI installs it (see the workflow note at the bottom).
//
// The page route imports the generated HTML fragment at build time, so the in-site render is
// a static asset (no WASM compiler shipped to the browser). See the route + papers.ts.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { homedir } from "node:os";

import { makeScrollersFocusable } from "./scrollable-html.mjs";

const __dirname = dirname(fileURLToPath(import.meta.url));
const SITE = resolve(__dirname, "..");
const REPO_ROOT = resolve(SITE, ".."); // [OPUS-4.8] sq-mraf: to invoke the shared gates.
const EVIDENCE_PATH = join(SITE, "src", "data", "paper-evidence.json");
const RESOLVED_EVIDENCE = join(SITE, "src", "generated", "paper-evidence.json");
const PAPERS_DIR = join(SITE, "papers");
const PDF_OUT_DIR = join(SITE, "public", "papers");
const HTML_OUT_DIR = join(SITE, "src", "generated", "papers");

// [OPUS-4.8] sq-d8or — anti-drift "GENERATED at build time" header for the build-copied
// HTML fragments under src/generated/papers/. The fragment is the in-site render compiled
// from the tracked papers/<slug>.typ source on every `prebuild`; it is git-ignored
// (site/.gitignore: /src/generated/) and must NEVER be hand-edited. A leading HTML comment
// is invisible when the route injects the fragment via dangerouslySetInnerHTML, so it adds
// no render cost while making the provenance unmistakable to anyone who opens the file.
// `source` is the .typ this fragment was compiled from.
function generatedHeader(source) {
  return (
    `<!-- GENERATED at build time by site/scripts/build-papers.mjs from papers/${source} -->\n` +
    `<!-- DO NOT EDIT: regenerate with \`npm run build-papers\` (or \`npm run build\`). -->\n`
  );
}

// ---- resolve the typst binary -------------------------------------------------------------
function resolveTypst() {
  const candidates = [
    process.env.TYPST_BIN,
    "typst",
    join(homedir(), ".local", "bin", "typst"),
    join(homedir(), ".cargo", "bin", "typst"),
  ].filter(Boolean);
  for (const c of candidates) {
    try {
      execFileSync(c, ["--version"], { stdio: "ignore" });
      return c;
    } catch {
      /* try next */
    }
  }
  return null;
}

// ---- the registry (parsed from papers.ts without importing TS) ----------------------------
// papers.ts is the single source of truth; we read the slug + source list from it via a tiny
// regex so this plain .mjs build step needs no TS toolchain. The shape is asserted below.
function readRegistry() {
  const src = readFileSync(join(SITE, "src", "data", "papers.ts"), "utf8");
  const slugs = [...src.matchAll(/slug:\s*"([^"]+)"/g)].map((m) => m[1]);
  const sources = [...src.matchAll(/source:\s*"([^"]+)"/g)].map((m) => m[1]);
  if (slugs.length === 0 || slugs.length !== sources.length) {
    throw new Error(
      `build-papers: could not parse papers.ts (slugs=${slugs.length}, sources=${sources.length})`,
    );
  }
  return slugs.map((slug, i) => ({ slug, source: sources[i] }));
}

// The resolver validates the evidence schema. Scan the prose of the tracked sources
// before writing anything, including the resolved JSON.
//   - scripts/check-no-perf-numbers.py --enforce <each .typ> <paper-evidence.json>
//       (the Python gate dispatches a `.typ` path → the accessor-aware Typst scan, and a
//        paper-evidence.json path → the prose-field scan — beads sq-mkza + sq-4hga).
//   - scripts/check-privacy-claims.sh  (whole-tree; its git-ls-files surface already includes
//       site/papers/**/*.typ + paper-evidence.json — beads sq-mkza + sq-4hga).
// Both gates consume the SINGLE shared forbidden-phrase list (scripts/honesty-phrases.json),
// so there is ONE source of truth and zero drift between the CI gate and this build boundary.
// FAIL-CLOSED: a non-zero gate exit aborts the build (the artifacts are never written). This
// is deliberately strict — a published paper is the highest-stakes outward surface, so an
// un-scanned or violating paper must not compile. python3 + bash are stdlib-level CI deps
// (the gates already run in docs-quality.yml); a genuinely missing interpreter is itself a
// build failure, not a silent skip.
//
// HONEST SCOPE: re-running the gates here catches the same COARSE class (forbidden phrase /
// hard-coded result number); it does NOT catch a subtle semantic overclaim — that remains the
// Stage-5 claims↔evidence human review in skills/academic-paper/SKILL.md.
function runBuildBoundaryHonestyScan(papers) {
  const perfGate = join(REPO_ROOT, "scripts", "check-no-perf-numbers.py");
  const privacyGate = join(REPO_ROOT, "scripts", "check-privacy-claims.sh");
  const sharedList = join(REPO_ROOT, "scripts", "honesty-phrases.json");
  for (const p of [perfGate, privacyGate, sharedList]) {
    if (!existsSync(p)) {
      console.error(`\n[paper-factory] BUILD-BOUNDARY HONESTY SCAN: required gate missing: ${p}\n`);
      process.exit(1);
    }
  }
  const typPaths = papers.map((p) => join(PAPERS_DIR, p.source)).filter((t) => existsSync(t));

  const run = (label, cmd, cmdArgs) => {
    try {
      // inherit stderr so a finding is visible; capture nothing — the gate self-reports.
      execFileSync(cmd, cmdArgs, { cwd: REPO_ROOT, stdio: ["ignore", "inherit", "inherit"] });
    } catch (e) {
      const code = typeof e.status === "number" ? e.status : 1;
      console.error(
        `\n[paper-factory] BUILD-BOUNDARY HONESTY SCAN FAILED (${label}, exit ${code}).\n` +
          "  A paper .typ source or an evidence note carries a forbidden ZK/MPC claim or a\n" +
          "  hard-coded result number. Hedge the wording / route the number through the\n" +
          "  paper-evidence.json accessor, or add the inline allow marker. The factory will\n" +
          "  not serve an un-scanned paper. (Shared list: scripts/honesty-phrases.json.)\n",
      );
      process.exit(1);
    }
  };

  // Perf gate over the exact paper sources + the evidence file (explicit paths => --enforce).
  run("no-perf-numbers", "python3", [perfGate, "--enforce", ...typPaths, EVIDENCE_PATH]);
  // Privacy gate (whole-tree; already covers the paper surface + the evidence file).
  run("privacy-claims", "bash", [privacyGate]);

  console.log(
    `[paper-factory] build-boundary honesty scan passed: ${typPaths.length} paper source(s) ` +
      "+ paper-evidence.json scanned by both honesty gates (shared phrase list).",
  );
}

// Resolve once, before either the real compiler or the placeholder branch.
// A failed check must abort even if an older generated file exists.
function resolveEvidence() {
  const verifier = join(REPO_ROOT, "scripts", "verify-paper-evidence.py");
  try {
    execFileSync("python3", [verifier, "--strict", "--output", RESOLVED_EVIDENCE], {
      cwd: REPO_ROOT,
      stdio: ["ignore", "inherit", "inherit"],
    });
  } catch {
    console.error("[paper-factory] Could not resolve paper evidence. Check the bindings and their sources.");
    process.exit(1);
  }
  return readFileSync(RESOLVED_EVIDENCE, "utf8");
}

// ---- compile one paper to PDF + HTML ------------------------------------------------------
function compilePaper(typst, paper, evidenceJson) {
  const typPath = join(PAPERS_DIR, paper.source);
  if (!existsSync(typPath)) {
    throw new Error(`build-papers: paper source not found: ${typPath}`);
  }
  const pdfOut = join(PDF_OUT_DIR, `${paper.slug}.pdf`);
  const htmlOut = join(HTML_OUT_DIR, `${paper.slug}.html`);
  const common = ["--root", SITE, "--input", `data=${evidenceJson}`];

  // PDF (the download). A headline() gate violation panics here and aborts the build.
  execFileSync(typst, ["compile", typPath, pdfOut, ...common], { stdio: ["ignore", "ignore", "inherit"] });

  // HTML (the in-site render) — Typst native HTML export. `--features html` is required; the
  // experimental-feature + page-rule warnings on stderr are expected and harmless.
  execFileSync(
    typst,
    ["compile", typPath, htmlOut, "--format", "html", "--features", "html", ...common],
    { stdio: ["ignore", "ignore", "inherit"] },
  );

  // Extract just the <body> inner HTML so the React route can inject it as a fragment.
  const full = readFileSync(htmlOut, "utf8");
  const body = full.match(/<body[^>]*>([\s\S]*)<\/body>/i);
  const fragment = makeScrollersFocusable(body ? body[1] : full);
  // [OPUS-4.8] sq-d8or — stamp the build-time provenance header (invisible HTML comment).
  writeFileSync(htmlOut, generatedHeader(paper.source) + fragment, "utf8");

  console.log(`[paper-factory] built ${paper.slug}: ${pdfOut} + ${htmlOut}`);
}

// ---- main ---------------------------------------------------------------------------------
function main() {
  const papers = readRegistry();
  runBuildBoundaryHonestyScan(papers);
  const evidenceJson = resolveEvidence();
  const typst = resolveTypst();

  mkdirSync(PDF_OUT_DIR, { recursive: true });
  mkdirSync(HTML_OUT_DIR, { recursive: true });

  if (!typst) {
    // Graceful degradation: a contributor without Typst installed can still run the site.
    // CI MUST have Typst (the workflow installs it) so the real PDFs/HTML are produced; here
    // we emit honest placeholders so `next build` does not hard-fail on a missing binary, and
    // we surface a loud warning.
    console.warn(
      "\n[paper-factory] WARNING: `typst` not found — emitting placeholder paper artifacts.\n" +
        "  Install Typst 0.15+ (https://github.com/typst/typst/releases) so real PDFs/HTML build.\n" +
        "  CI installs it; this fallback is for local dev without Typst only.\n",
    );
    for (const p of papers) {
      const placeholder = `<p class="paper-placeholder">This paper renders from <code>papers/${p.source}</code>. ` +
        `Install the Typst CLI to build it locally; CI builds it automatically.</p>`;
      // [OPUS-4.8] sq-d8or — same build-time provenance header on the placeholder fragment.
      writeFileSync(join(HTML_OUT_DIR, `${p.slug}.html`), generatedHeader(p.source) + placeholder, "utf8");
      // a 1-line text PDF stand-in is not produced; the route guards a missing PDF asset.
    }
    return;
  }

  for (const p of papers) compilePaper(typst, p, evidenceJson);

  console.log(`[paper-factory] done: ${papers.length} paper(s).`);
}

main();
