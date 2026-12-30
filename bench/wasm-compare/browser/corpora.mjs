// The small tiers of the published suites that compare.mjs can load instead of its own
// generated data. Corpus, queries and expected row counts are those of the native suite.

import path from "node:path";
import { spawnSync } from "node:child_process";
import { readdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const BENCH = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");

/** The scale is the one that the suite's expected-rows.tsv holds for. */
export const CORPORA = {
  sp2b: { scale: "250000", format: "turtle" },
  watdiv: { scale: "1", format: "ntriples" },
};

/** The queries of the suite in `dir`, each with the row count from its expected-rows.tsv. */
export async function readSuite(dir) {
  const expected = new Map();
  for (const line of (await readFile(path.join(dir, "expected-rows.tsv"), "utf8")).split("\n")) {
    if (line === "" || line.startsWith("#")) continue;
    const [query, rows] = line.split("\t");
    if (!/^\d+$/.test(rows)) throw new Error(`${dir}/expected-rows.tsv: no row count in '${line}'`);
    expected.set(query, Number(rows));
  }
  const files = (await readdir(path.join(dir, "queries"))).filter((f) => f.endsWith(".rq")).sort();
  const names = files.map((f) => f.slice(0, -".rq".length));
  const unmatched = [...names.filter((n) => !expected.has(n)), ...[...expected.keys()].filter((n) => !names.includes(n))];
  if (names.length === 0 || unmatched.length > 0) {
    throw new Error(`${dir}: queries and expected-rows.tsv differ: ${unmatched.join(", ") || "no queries"}`);
  }
  return Promise.all(
    names.map(async (name, i) => ({
      name,
      sparql: await readFile(path.join(dir, "queries", files[i]), "utf8"),
      rows: expected.get(name),
    })),
  );
}

/**
 * Makes sure that the corpus exists (its gen.sh caches it) and describes it.
 *
 * @returns {Promise<{ name: string, format: string, file: string, queries: object[] }>}
 */
export async function prepareCorpus(id) {
  const { scale, format } = CORPORA[id];
  const dir = path.join(BENCH, id);
  const gen = spawnSync("bash", [path.join(dir, "gen.sh"), scale], { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  if (gen.status !== 0) throw new Error(`bench/${id}/gen.sh ${scale} failed (exit ${gen.status}): no corpus`);
  return { name: `${id}-${scale}`, format, file: gen.stdout.trim().split("\n").at(-1), queries: await readSuite(dir) };
}
