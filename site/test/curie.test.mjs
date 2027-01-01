import assert from "node:assert/strict";
import { test } from "node:test";
import { curie } from "../src/lib/curie.ts";

test("display shortens only a complete leading namespace and preserves the local text", () => {
  assert.equal(curie("http://xmlns.com/foaf/0.1/name"), "foaf:name");
  assert.equal(curie("http://example.org/😀%2Fx"), "ex:😀%2Fx");
  assert.equal(curie("http://purl.org/dc/terms/title"), "dct:title");
  assert.equal(curie("http://purl.org/dc/elements/1.1/title"), "dc:title");
  assert.equal(curie("urn:see:http://example.org/a"), "urn:see:http://example.org/a");
});
