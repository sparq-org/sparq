// Unit tests for the dataset side of the SPARQL editor's completion.
//
// Run via:   npm run test:unit   (gui/app)
import { test } from "node:test";
import assert from "node:assert/strict";

import { findDatasetTerms, labelLanguages, MAX_INDEXED_QUADS } from "./dataset-terms.js";

/** Stands in for the wasm class and records its life cycle. */
class FakeIndex {
  static log: string[] = [];
  private readonly data: string;
  constructor(data: string, format: string) {
    this.data = data;
    FakeIndex.log.push(`new ${format} ${data}`);
  }
  complete(prefix: string): string {
    return JSON.stringify([{ iri: `${this.data}/${prefix}`, kind: "iri", edits: 0 }]);
  }
  free(): void {
    FakeIndex.log.push(`free ${this.data}`);
  }
}

const load = async () => FakeIndex;
const source = (storeEpoch: number, data: string | null, storeSize = 1) => ({
  storeEpoch,
  storeSize,
  serializeStore: () => data,
});

test("builds one index per store epoch and frees the one before", async () => {
  const [first, second] = await Promise.all([
    findDatasetTerms(source(1, "a"), "x", 5, load),
    findDatasetTerms(source(1, "a"), "y", 5, load),
  ]);
  assert.deepEqual([first[0].iri, second[0].iri], ["a/x", "a/y"]);
  assert.equal((await findDatasetTerms(source(2, "b"), "x", 5, load))[0].iri, "b/x");
  assert.deepEqual(FakeIndex.log, ["new trig a", "free a", "new trig b"]);
});

test("says why there are no terms", async () => {
  await assert.rejects(
    findDatasetTerms(source(3, "c", MAX_INDEXED_QUADS + 1), "x", 5, load),
    /off above/,
  );
  await assert.rejects(
    findDatasetTerms(source(3, "c"), "x", 5, () => Promise.reject(new Error("404"))),
    /unavailable in this build/,
  );
  await assert.rejects(findDatasetTerms(source(3, null), "x", 5, load), /engine/);
});

test("prefers the reader's languages, then their base language, then any", () => {
  assert.deepEqual(labelLanguages(["en-US", "de"]), ["en-US", "de", "en", "*"]);
  assert.deepEqual(labelLanguages([]), ["*"]);
});

test("the size limit is inclusive and completion passes the requested options", async () => {
  class OptionsIndex {
    constructor(readonly data: string) {}
    complete(prefix: string, limit: number, languages: string[], edits: number): string {
      assert.equal(this.data, "");
      assert.equal(prefix, "city");
      assert.equal(limit, 7);
      assert.equal(languages.at(-1), "*");
      assert.equal(edits, 1);
      return "[]";
    }
    free() {}
  }
  assert.deepEqual(await findDatasetTerms(source(4, "", 100_000), "city", 7, async () => OptionsIndex), []);
});

test("a late lookup cannot replace the newer index with a previous revision", async () => {
  let finish!: (index: typeof FakeIndex) => void;
  const pending = new Promise<typeof FakeIndex>((resolve) => { finish = resolve; });
  const earlier = findDatasetTerms(source(5, "old"), "x", 1, () => pending);
  const latest = source(6, "new");
  assert.equal((await findDatasetTerms(latest, "x", 1, load))[0].iri, "new/x");
  const before = FakeIndex.log.slice();
  finish(FakeIndex);
  await assert.rejects(earlier, /changed/);
  assert.equal((await findDatasetTerms(latest, "y", 1, load))[0].iri, "new/y");
  assert.deepEqual(FakeIndex.log, before);
});
