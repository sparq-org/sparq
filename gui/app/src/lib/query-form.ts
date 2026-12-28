// Heuristic SPARQL query-form classifier, shared by the engine dispatch (engine-context.tsx) and
// the Graph view tool's pre-run gate (graph-view-tool.tsx). Pure and DOM-free so it is
// unit-testable (query-form.test.ts) without React or WASM.

/** The SPARQL forms the WASM Store dispatches on (it has a separate verb per form). */
export type QueryForm = "select" | "ask" | "construct" | "describe" | "update";

/** An IRI in angle brackets, which can hold `\u00E9` and `\U0001F600` escapes. */
const IRI_REF = /^<(?:[^<>"{}|^`\\\s]|\\u[0-9A-Fa-f]{4}|\\U[0-9A-Fa-f]{8})*>/;

/** The end of a text in which the IRI of a BASE or PREFIX comes next. */
const DECLARATION = /\b(?:BASE|PREFIX\s+[^\s:]*:)\s*$/i;

/**
 * Blank out SPARQL string literals (single/double/long), `#` comments, and IRI refs in a query,
 * so keyword detection cannot be fooled by `"SERVICE"` inside a literal, a comment, or an IRI
 * like `<http://example.org/service>`. A `<` is treated as an IRI opener only when a
 * whitespace-free IRI body up to `>` follows (so a comparison `?x < 5` is untouched). In the
 * prologue there are no comparisons, so anything up to `>` is the IRI, also a malformed one: the
 * engine can then report that, and not a keyword inside it. Each is replaced by as many spaces,
 * so an offset in the result is an offset in the query. An escaped
 * character of a prefixed name (`ex:it\'s`) becomes `__`: part of the name, and nothing else.
 */
export function blankLiteralsCommentsAndIris(sparql: string): string {
  let out = "";
  let i = 0;
  let prologue = true;
  const n = sparql.length;
  while (i < n) {
    const c = sparql[i];
    if (c === "#") {
      // Comment: skip to end of line.
      const start = i;
      while (i < n && sparql[i] !== "\n" && sparql[i] !== "\r") i++;
      out += " ".repeat(i - start);
      continue;
    }
    if (c === "'" || c === '"') {
      // String literal: honour long (triple-quoted) forms and backslash escapes.
      const start = i;
      const quote = c;
      const long = sparql.startsWith(quote.repeat(3), i);
      const close = long ? quote.repeat(3) : quote;
      i += close.length;
      while (i < n) {
        if (sparql[i] === "\\") {
          i += 2;
          continue;
        }
        if (sparql.startsWith(close, i)) {
          i += close.length;
          break;
        }
        i++;
      }
      i = Math.min(i, n);
      out += " ".repeat(i - start);
      continue;
    }
    if (c === "<") {
      // IRI ref: skip only a whitespace-free <...> body (IRIs cannot contain whitespace),
      // leaving comparison operators like `?x < 5` alone.
      prologue &&= DECLARATION.test(out);
      const m = (prologue ? /^<[^>]*>/ : IRI_REF).exec(sparql.slice(i));
      if (m) {
        i += m[0].length;
        out += " ".repeat(m[0].length);
        continue;
      }
    }
    if (c === "\\" && i + 1 < n) {
      out += "__";
      i += 2;
      continue;
    }
    out += c;
    i++;
  }
  return out;
}

/** BASE, VERSION and PREFIX, in a text whose IRIs and strings are blanked out. */
const PROLOGUE = /^\s*(?:(?:BASE\b|VERSION\b|PREFIX\s+[^\s:]*:)\s*)*/i;

/** The offset of a query's first keyword after the prologue, in its blanked-out text. */
export function prologueEnd(blanked: string): number {
  return PROLOGUE.exec(blanked)?.[0].length ?? 0;
}

/** Classify a query by its first significant keyword (after comments and PREFIX/BASE). */
export function classifyQuery(q: string): QueryForm {
  const text = blankLiteralsCommentsAndIris(q);
  const m = text.slice(prologueEnd(text)).match(
    /\b(SELECT|ASK|CONSTRUCT|DESCRIBE|INSERT|DELETE|LOAD|CLEAR|CREATE|DROP|COPY|MOVE|ADD)\b/i,
  );
  const kw = m ? m[1].toUpperCase() : "SELECT";
  if (kw === "ASK") return "ask";
  if (kw === "CONSTRUCT") return "construct";
  if (kw === "DESCRIBE") return "describe";
  if (["INSERT", "DELETE", "LOAD", "CLEAR", "CREATE", "DROP", "COPY", "MOVE", "ADD"].includes(kw))
    return "update";
  return "select";
}

/** A CONSTRUCT / DESCRIBE result: the engine's N-Triples and how many triples it holds. */
export interface GraphOutcome {
  kind: "graph";
  ntriples: string;
  tripleCount: number;
}

/** Wrap an N-Triples document (one triple per line) as the result panel's graph outcome. */
export function graphOutcome(ntriples: string): GraphOutcome {
  const tripleCount = ntriples.split("\n").filter((l) => l.trim().length > 0).length;
  return { kind: "graph", ntriples, tripleCount };
}

/**
 * Why the Graph view tool must NOT execute `query`, or `null` when it may run.
 *
 * The tool renders only graph results, so it runs CONSTRUCT and DESCRIBE and nothing else. The
 * check happens BEFORE execution: an UPDATE typed into the tool is refused instead of mutating
 * the live store while the result pane reports a no-op (#5783).
 */
export function graphViewRefusal(query: string): string | null {
  const form = classifyQuery(query);
  if (form === "construct" || form === "describe") return null;
  if (form === "update") {
    return "Not run: this is a SPARQL UPDATE, and the Graph view only runs CONSTRUCT or DESCRIBE queries. The store was not changed. Run updates from the query editor.";
  }
  return `Not run: this is a ${form.toUpperCase()} query, and the Graph view only runs CONSTRUCT or DESCRIBE queries.`;
}
