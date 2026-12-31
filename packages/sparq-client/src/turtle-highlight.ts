// [OPUS-4.8] sq-8uew — a framework-agnostic Turtle/TriG/N-Triples/N-Quads tokenizer for
// syntax highlighting.
//
// The sibling of `sparql-highlight.ts`: a pure `tokenizeTurtle(text)` over a string returning
// a flat, gap-free token list a renderer wraps in styled spans. It is deliberately
// DEPENDENCY-FREE and FRAMEWORK-AGNOSTIC (no DOM, no React) so the SAME tokenizer serves the
// Next.js site results/dataset views and the Tauri 2 webview. It is a pragmatic LEXER for
// highlighting, not an RDF parser: it never rejects input and always reproduces the source
// exactly when the token texts are concatenated (the load-bearing property the overlay editor
// relies on — the highlight layer must align with the source glyph-for-glyph).
//
// Coverage — the family of RDF text serialisations the lean wasm bundle reads and writes:
//   * Turtle / TriG — `@prefix` / `@base` directives, the SPARQL-style `PREFIX` / `BASE`
//     directives (Turtle 1.1), the `a` keyword, prefixed names (`foaf:name`, `:local`),
//     IRIs (`<…>`), string literals (single / long / `^^datatype` / `@lang`), numbers,
//     booleans, blank-node labels (`_:b`), `#` comments, and the `{ } [ ] ( ) ; , .`
//     structural punctuation. TriG named-graph braces are just punctuation.
//   * N-Triples / N-Quads — a strict subset of the above (only IRIs, strings, `_:` bnodes,
//     and the `.` terminator; N-Quads adds a trailing graph IRI), highlighted by the same
//     rules.
//
// The token TYPE set is intentionally identical to `SparqlTokenType` so the existing
// `.sq-tok-*` CSS classes style both — no new palette, theme-following highlighting for free.
// No performance claim is made here (this repo's work box is non-canonical).

import {
  isDigit,
  isNameChar,
  isNameStart,
  isWs,
  scanIri,
  scanNameLike,
  scanNumber,
  scanString,
} from "./lexer.js";
import type { SparqlToken, SparqlTokenType } from "./sparql-highlight.js";

/** The lexical class of a highlighted Turtle/TriG/N-Triples/N-Quads token. Aliased to
 * {@link SparqlTokenType} so one renderer + one CSS palette styles both languages. */
export type TurtleTokenType = SparqlTokenType;

/** One token: its source `text` and lexical `type`. Concatenating every `text` in order
 * reproduces the input string exactly. Aliased to {@link SparqlToken}. */
export type TurtleToken = SparqlToken;

// The keywords of Turtle and TriG. `@prefix`, `@base` and `@version` are the `@`-prefixed forms;
// `PREFIX`, `BASE` and `VERSION` the case-insensitive ones that SPARQL shares. TriG may write
// `GRAPH` before a graph's name. `a` (the rdf:type shorthand) and the boolean literals are
// handled in the lexer, not this set.
const TURTLE_KEYWORDS = new Set<string>(["PREFIX", "BASE", "VERSION", "GRAPH"]);

const BOOLEANS = new Set<string>(["true", "false"]);

/**
 * Tokenize a Turtle / TriG / N-Triples / N-Quads document for HIGHLIGHTING. Pure: no side
 * effects, no DOM. The returned tokens are gap-free and ordered — `tokens.map(t => t.text)
 * .join("")` equals the input exactly (so an overlay renderer aligns with the source). This is
 * a forgiving lexer, not a validator: malformed input (an unterminated string/IRI, a stray
 * character) is still tokenized to end-of-input rather than throwing.
 */
export function tokenizeTurtle(input: string): TurtleToken[] {
  const tokens: TurtleToken[] = [];
  const n = input.length;
  let i = 0;
  const push = (text: string, type: TurtleTokenType): void => {
    if (text.length > 0) tokens.push({ text, type });
  };

  while (i < n) {
    const c = input[i];

    // Whitespace run.
    if (isWs(c)) {
      let j = i + 1;
      while (j < n && isWs(input[j])) j++;
      push(input.slice(i, j), "plain");
      i = j;
      continue;
    }

    // Comment: `#` to end of line. (`#` is only a comment outside an IRI/string, which is
    // already handled because those are consumed whole below.)
    if (c === "#") {
      let j = i + 1;
      while (j < n && input[j] !== "\n" && input[j] !== "\r") j++;
      push(input.slice(i, j), "comment");
      i = j;
      continue;
    }

    // IRI ref: `<` … `>`. Any other `<` (as in `<<`) is punctuation, below.
    if (c === "<") {
      const j = scanIri(input, i);
      if (j > i) {
        push(input.slice(i, j), "iri");
        i = j;
        continue;
      }
    }

    // String literal: '...', "...", '''...''', """...""" (with \-escapes). A following
    // `@lang` or `^^datatype` is emitted as its own adjacent token (below).
    if (c === '"' || c === "'") {
      const j = scanString(input, i, c);
      push(input.slice(i, j), "string");
      i = j;
      continue;
    }

    // `@prefix` / `@base` directive, or a `@lang` tag immediately after a string literal.
    // Both start with `@`; classify by the directive word that follows.
    if (c === "@") {
      let j = i + 1;
      while (j < n && isNameChar(input[j]) && input[j] !== ".") j++;
      const word = input.slice(i, j);
      // `@prefix` / `@base` are directives (keyword); a bare `@en` / `@en-GB` lang tag is part
      // of the literal so we colour it as a string.
      const bare = word.slice(1).toLowerCase();
      push(word, /^(?:prefix|base|version)$/.test(bare) ? "keyword" : "string");
      i = j;
      continue;
    }

    // `^^` datatype marker — punctuation; the datatype IRI/prefixed name follows as its own
    // token.
    if (c === "^" && input[i + 1] === "^") {
      push("^^", "punctuation");
      i += 2;
      continue;
    }

    // Number: a leading digit, or a `+`/`-`/`.` immediately followed by a digit.
    if (
      isDigit(c) ||
      ((c === "+" || c === "-" || c === ".") && i + 1 < n && isDigit(input[i + 1]))
    ) {
      const j = scanNumber(input, i);
      // A bare `.` (statement terminator) is punctuation, not a number — scanNumber returns
      // i unchanged in that case.
      if (j > i) {
        push(input.slice(i, j), "number");
        i = j;
        continue;
      }
    }

    // Name-like run: a keyword, a prefixed name (`foaf:name`, `:local`), a blank-node label
    // (`_:b0`), the `a` shorthand, or a boolean.
    if (isNameStart(c) || c === ":") {
      const j = scanNameLike(input, i);
      const text = input.slice(i, j);
      push(text, classifyNameLike(text));
      i = j;
      continue;
    }

    // Single-char structural punctuation: `{ } [ ] ( ) ; , .`
    push(c, "punctuation");
    i += 1;
  }

  return tokens;
}

/** Classify a name-like run already extracted by {@link scanNameLike}. */
function classifyNameLike(text: string): TurtleTokenType {
  if (text.indexOf(":") !== -1) return "prefixed"; // foaf:name, ex:alice, :local, rdf:type
  if (text === "a") return "keyword"; // the rdf:type shorthand
  const upper = text.toUpperCase();
  if (TURTLE_KEYWORDS.has(upper)) return "keyword";
  if (BOOLEANS.has(text.toLowerCase())) return "keyword";
  return "plain";
}
