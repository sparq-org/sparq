// [SONNET-4.6] Pin the shared numeric-literal classification used by both result renderers.
import assert from "node:assert/strict";
import test from "node:test";

import { isNumericLiteral } from "../src/lib/numeric-literal.ts";

const XSD = "http://www.w3.org/2001/XMLSchema#";

test("isNumericLiteral accepts finite literals with supported XSD numeric datatypes", () => {
  for (const [datatype, value] of [
    ["integer", "-3"],
    ["decimal", "3.5"],
    ["double", "1.2e3"],
    ["byte", "127"],
    ["unsignedLong", "42"],
  ]) {
    assert.equal(
      isNumericLiteral({ type: "literal", datatype: XSD + datatype, value }),
      true,
      datatype,
    );
  }
});

test("isNumericLiteral rejects non-numeric terms, datatypes, and values", () => {
  assert.equal(isNumericLiteral(undefined), false);
  assert.equal(isNumericLiteral({ type: "uri", value: "https://example.test/3" }), false);
  assert.equal(isNumericLiteral({ type: "literal", value: "3" }), false);
  assert.equal(
    isNumericLiteral({ type: "literal", datatype: XSD + "string", value: "3" }),
    false,
  );
  assert.equal(
    isNumericLiteral({ type: "literal", datatype: XSD + "double", value: "NaN" }),
    false,
  );
});

test("all XSD numeric families can supply a chart column", () => {
  for (const [name, value] of [
    ["float", "1.e2"], ["long", "-123"], ["int", "0"], ["short", "+42"],
    ["positiveInteger", "1"], ["nonNegativeInteger", "0"], ["unsignedInt", "42"],
    ["negativeInteger", "-1"], ["nonPositiveInteger", "0"], ["unsignedByte", "255"],
    ["unsignedShort", "65535"],
  ]) assert.ok(isNumericLiteral({ type: "literal", datatype: XSD + name, value }), name);
});

test("a value that its datatype cannot write stays out of charts", () => {
  for (const [name, value] of [
    ["double", " "], ["decimal", "1e2"], ["integer", "1.5"], ["int", "0x10"], ["double", "1e999"],
  ]) assert.equal(isNumericLiteral({ type: "literal", datatype: XSD + name, value }), false, name);
});
