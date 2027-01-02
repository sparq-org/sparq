// Unit tests for problem-report.ts: the diagnostic text and the prefilled issue link.
// Run via `npm run test:unit` (gui/app).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

import {
  diagnosticText,
  issueUrl,
  maxUrlLength,
  SECURITY_POLICY_URL,
  TRUNCATION_NOTE,
  type Diagnostics,
} from "./problem-report.js";

const REPO = new URL("../../../../", import.meta.url);

const DIAGNOSTICS: Diagnostics = {
  version: "1.2.3",
  desktop: true,
  platform: "Linux x86_64",
  userAgent: "Mozilla/5.0 (X11; Linux x86_64)",
  activeTool: "query",
  engine: { kind: "ready" },
  storeQuads: 26,
  inferenceMode: "off",
  errors: [],
};

test("diagnosticText – states every fact on its own line", () => {
  assert.equal(
    diagnosticText(DIAGNOSTICS),
    `App version: 1.2.3
Running as: desktop app
Platform: Linux x86_64
User agent: Mozilla/5.0 (X11; Linux x86_64)
Active tool: query
Engine status: ready
Store size: 26 quads
Inference mode: off
Last error: none since the app started`,
  );
});

test("diagnosticText – lists the errors, and redacts the engine's status message", () => {
  const text = diagnosticText({
    ...DIAGNOSTICS,
    desktop: false,
    engine: { kind: "error", message: 'cannot load "Alice"' },
    errors: [
      { source: "import", message: "first" },
      { source: "query", message: "second" },
    ],
  });
  assert.match(text, /^Running as: web app$/m);
  assert.match(text, /^Engine status: error \(cannot load \[removed\]\)$/m);
  assert.match(text, /^Last error: \[query\] second$/m);
  assert.ok(text.endsWith("Recent errors, oldest first:\n- [import] first\n- [query] second"));
});

test("issueUrl – every parameter is a field of the issue form it opens", () => {
  for (const kind of ["bug", "feature"] as const) {
    const params = new URL(issueUrl(kind, diagnosticText(DIAGNOSTICS), 6000).url).searchParams;
    const template = params.get("template");
    assert.equal(template, `${kind}.yml`);
    const form = readFileSync(new URL(`.github/ISSUE_TEMPLATE/${template}`, REPO), "utf8");
    const ids = [...form.matchAll(/^ {4}id: (\S+)$/gm)].map((m) => m[1]);
    for (const key of params.keys()) {
      if (key !== "template") assert.ok(ids.includes(key), `${kind}.yml has no field ${key}`);
    }
  }
});

test("issueUrl – carries exactly the given text, and nothing the user removed", () => {
  const text = 'App version: 1.2.3\nodd & "text" + 100% #é😀';
  const bug = issueUrl("bug", text, 6000);
  assert.equal(bug.truncated, false);
  const params = new URL(bug.url).searchParams;
  assert.equal(params.get("logs"), text);
  assert.equal(params.get("version"), "1.2.3");
  assert.equal(new URL(issueUrl("feature", text, 6000).url).searchParams.get("context"), text);
  assert.equal(new URL(issueUrl("bug", "edited", 6000).url).searchParams.has("version"), false);
});

test("issueUrl – cuts a long text to the limit, says so, and never splits a character", () => {
  for (const unit of ["a", "é", "😀", "\n", "a😀"]) {
    const text = unit.repeat(9000);
    const { url, truncated } = issueUrl("bug", text, 2000);
    assert.equal(truncated, true);
    assert.ok(url.length <= 2000 && url.length > 1950, `${JSON.stringify(unit)}: ${url.length}`);
    const logs = new URL(url).searchParams.get("logs") ?? "";
    assert.ok(logs.endsWith(TRUNCATION_NOTE));
    assert.ok(text.startsWith(logs.slice(0, -TRUNCATION_NOTE.length)));
  }
});

test("maxUrlLength – only the Windows desktop app needs the short limit", () => {
  const windows = "Mozilla/5.0 (Windows NT 10.0; Win64; x64)";
  assert.ok(maxUrlLength(true, windows) < maxUrlLength(false, windows));
  assert.equal(maxUrlLength(true, "X11; Linux"), maxUrlLength(false, windows));
});

test("the desktop shell accepts the links built here", () => {
  // links.rs repeats the two addresses and the characters URLSearchParams can emit.
  const rust = readFileSync(new URL("gui/src-tauri/src/links.rs", REPO), "utf8");
  const form = /const ISSUE_FORM: &str = "([^"]+)"/.exec(rust)?.[1] ?? "";
  assert.ok(rust.includes(`const SECURITY_POLICY: &str = "${SECURITY_POLICY_URL}"`));
  let everything = "";
  for (let c = 0; c < 0x250; c++) everything += String.fromCharCode(c);
  const { url } = issueUrl("bug", everything, 6000);
  assert.ok(form && url.startsWith(form));
  assert.match(url.slice(form.length), /^[A-Za-z0-9*\-._+%&=]*$/);
});

test("an edited version cannot take the whole issue link", () => {
  const text = "App version: " + "😀".repeat(200) + "\nError";
  const { url, truncated } = issueUrl("bug", text, 2000);
  assert.ok(truncated);
  assert.ok(url.length <= 2000);
  const logs = new URL(url).searchParams.get("logs")!;
  assert.ok(logs.endsWith(TRUNCATION_NOTE));
  assert.ok(text.startsWith(logs.slice(0, -TRUNCATION_NOTE.length)));
});

test("an exact fit keeps the full report", () => {
  const text = "a".repeat(500);
  const full = issueUrl("bug", text, 2000);
  assert.deepEqual(issueUrl("bug", text, full.url.length), full);
  assert.ok(issueUrl("bug", text, full.url.length - 1).truncated);
});
