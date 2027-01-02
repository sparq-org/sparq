import { isWritableIri } from "@sparq/client";

// RFC 3987 as the engine's parser applies it. `isWritableIri` alone is not enough: it only
// rules out characters that end the token, and the parser also rejects `%zz` or `a[1]`.
const UCS =
  "\\u{A0}-\\u{D7FF}\\u{F900}-\\u{FDCF}\\u{FDF0}-\\u{FFEF}" +
  Array.from({ length: 13 }, (_, i) => `\\u{${(i + 1).toString(16)}0000}-\\u{${(i + 1).toString(16)}FFFD}`).join("") +
  "\\u{E1000}-\\u{EFFFD}";
const PCT = "%[0-9A-Fa-f]{2}";
const REG = `[A-Za-z0-9\\-._~!$&'()*+,;=${UCS}]|${PCT}`;
const PCHAR = `[A-Za-z0-9\\-._~!$&'()*+,;=:@${UCS}]|${PCT}`;
const IP_LITERAL = String.raw`\[(?:([0-9a-fA-F:.]+)|[vV][0-9a-fA-F]+\.[A-Za-z0-9._~!$&'()*+,;=:-]+)\]`;
const PRIVATE = String.raw`[\uE000-\uF8FF\u{F0000}-\u{FFFFD}\u{100000}-\u{10FFFD}]`;
const ABSOLUTE_IRI = new RegExp(
  `^[A-Za-z][A-Za-z0-9+\\-.]*:` +
    `(?://(?:(?:${REG}|:)*@)?(?:(?:${REG})*|${IP_LITERAL})(?::[0-9]*)?(?:/(?:${PCHAR}|/)*)?|(?!//)(?:${PCHAR}|/)*)` +
    `(?:\\?(?:${PCHAR}|${PRIVATE}|[/?])*)?(?:#(?:${PCHAR}|[/?])*)?$`,
  "u",
);

/** Whether a query can name this IRI. Only full IRIs: a query here has no base to resolve one. */
export function isQueryIri(iri: string): boolean {
  if (!isWritableIri(iri)) return false;
  const match = ABSOLUTE_IRI.exec(iri);
  // Use the URL parser for IPv6 only. Other IRI components have different rules.
  return match !== null && (match[1] === undefined || URL.canParse(`http://[${match[1]}]/`));
}
