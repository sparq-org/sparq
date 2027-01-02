// The step summary of the advisory jscpd run (docs-quality.yml): copied text in the docs.
//
// Usage: node scripts/jscpd-summary.mjs   (reads target/jscpd/jscpd-report.json)
//
// It reports two classes apart, because only one of them is exact:
//   * A block inside a code fence is reported when the same block stands in two files.
//   * The `markdown` class also pairs text that is not the same. Pairs of this repository's
//     research/ files, read with `--reporters console-full`, had entirely different text. The
//     class goes away under `--mode weak`, and `mild` acts like `strict`, so no setting keeps
//     the true ones only.
// So only the first class could ever become a gate.
//
// `.jscpd.json` holds the settings and has no comments (jscpd warns about unknown keys): `path`
// is the scope, and names `book/src` so that the rendered book stays out; `format` picks files
// by extension, and the fenced blocks in those files are read all the same.
import fs from "node:fs";

const P = "target/jscpd/jscpd-report.json";
let r = null;
try { r = JSON.parse(fs.readFileSync(P, "utf8")); } catch (e) { r = null; }
if (!r) {
  if (fs.existsSync(P)) {
    console.log("### docs-duplication (jscpd): BROKEN");
    console.log("The report `" + P + "` is unreadable or invalid.");
    process.exit(0);
  }
  console.log("### docs-duplication (jscpd): NO REPORT PRODUCED");
  console.log("");
  console.log("jscpd wrote no `" + P + "`, so nothing was measured. This is a BROKEN");
  console.log("lane, not a clean one — the reason is in the step log.");
  process.exit(0);
}
const total = (r.statistics || {}).total || {};
const dups = r.duplicates || [];
const prose = dups.filter(function (d) { return d.format === "markdown"; });
const code = dups.filter(function (d) { return d.format !== "markdown"; });
console.log("### docs-duplication (jscpd): " + code.length + " fenced-code clone(s), " +
            prose.length + " prose-class finding(s)");
console.log("");
if (!total.sources) {
  console.log("**Nothing was analysed** — 0 eligible blocks. The `path` scope in");
  console.log("`.jscpd.json` matched no markdown, so these zeros mean the lane is");
  console.log("vacuous, NOT that the docs are clone-free.");
  console.log("");
}
console.log("| class | findings | precision |");
console.log("|---|---|---|");
console.log("| fenced code blocks (`rust` / `bash` / `sparql` / …) | " + code.length +
            " | exact — real copy/paste, fix these |");
console.log("| `markdown` prose blocks | " + prose.length +
            " | LOW — matches non-identical prose (see scripts/jscpd-summary.mjs) |");
console.log("");
if (code.length) {
  console.log("Fenced-code clones:");
  console.log("");
  code.slice(0, 25).forEach(function (d) {
    console.log("- `" + d.format + "`, " + d.lines + " lines — `" + d.firstFile.name + ":" +
                d.firstFile.start + "` ↔ `" + d.secondFile.name + ":" + d.secondFile.start + "`");
  });
  if (code.length > 25) { console.log("- … " + (code.length - 25) + " more, full list in the step log"); }
  console.log("");
}
console.log("Analysed " + (total.sources || 0) + " eligible block(s) — a block below");
console.log("`minTokens` is not analysed at all, so that count moves when the knob does.");
console.log("");
console.log("Intentional repeats are allowlisted IN THE SOURCE with");
console.log("`<!-- jscpd:ignore-start -->` / `<!-- jscpd:ignore-end -->` (verified working for");
console.log("markdown). Reserve them for genuinely intentional duplication: wrapping a");
console.log("prose-class finding hides a tool defect rather than a repeat.");
console.log("");
console.log("Reproduce locally: `npx jscpd@5.0.12` — the repo-root `.jscpd.json` is picked");
console.log("up automatically. Add `--reporters console-full` to print the matched snippets");
console.log("and judge a finding for yourself.");
