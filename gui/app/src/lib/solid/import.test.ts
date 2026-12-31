import { test } from "node:test";
import assert from "node:assert/strict";

import { describeImport } from "./import.js";

const POD = "https://alice.example/notes/";
const failed = (...names: string[]) => names.map((name) => ({ url: POD + name, reason: "You may not read this." }));

test("an import says what it brought, and what it left out", () => {
  assert.deepEqual(describeImport({ documents: 1, others: 0, failed: [] }, 1), {
    complete: true,
    message: "Imported 1 document, 1 quad.",
  });
  assert.deepEqual(describeImport({ documents: 1200, others: 2, failed: [] }, 0), {
    complete: true,
    message: "Imported 1,200 documents, 0 quads. 2 files without RDF were left out.",
  });
  assert.deepEqual(describeImport({ documents: 2, others: 1, failed: failed("a", "b/") }, 5), {
    complete: false,
    message:
      "Imported 2 documents, 5 quads. 1 file without RDF was left out. " +
      "2 items could not be read. a: You may not read this. b: You may not read this.",
  });
  assert.match(
    describeImport({ documents: 2, others: 0, failed: failed("a", "b", "c", "d", "e") }, 5).message,
    /5 items could not be read\. a: .* b: .* c: [^:]*\. And 2 more\.$/,
  );
});
