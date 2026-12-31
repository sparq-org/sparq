// [GPT-5] Shared SPARQL-result numeric detection. Keep result renderers on one XSD datatype set.
import type { SparqlTerm } from "@/lib/sparq-wasm";

import { XSD } from "./curie";

const INTEGER = /^[+-]?\d+$/;
const DECIMAL = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)$/;
const DOUBLE = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/;

/** How each XSD numeric datatype writes its finite values. */
const NUMERIC_XSD = new Map([
  [`${XSD}decimal`, DECIMAL],
  [`${XSD}double`, DOUBLE],
  [`${XSD}float`, DOUBLE],
  ...[
    "integer",
    "nonPositiveInteger",
    "negativeInteger",
    "nonNegativeInteger",
    "positiveInteger",
    "long",
    "int",
    "short",
    "byte",
    "unsignedLong",
    "unsignedInt",
    "unsignedShort",
    "unsignedByte",
  ].map((name): [string, RegExp] => [XSD + name, INTEGER]),
]);

/** Whether a bound SPARQL result term is a finite XSD numeric literal. */
export function isNumericLiteral(term: SparqlTerm | undefined): boolean {
  if (term?.type !== "literal" || term.datatype === undefined) return false;
  const value = term.value.trim();
  return (
    NUMERIC_XSD.get(term.datatype)?.test(value) === true &&
    Number.isFinite(Number(value))
  );
}
