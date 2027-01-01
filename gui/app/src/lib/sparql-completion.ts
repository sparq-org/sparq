// What the SPARQL editor's completion popup offers: which token the caret is in, the matches
// among the query's own variables and prefixes, and the text a dataset term is inserted as.
// Pure, so it is tested without a DOM. The dataset terms come from `lib/dataset-terms.ts`.

import {
  COMMON_PREFIXES,
  declaredPrefixBindings,
  isWritableIri,
  tokenizeSparql,
  type PrefixBinding,
} from "@sparq/client";

/** The token at the caret. `[start, end)` is what accepting a completion replaces. */
export interface CompletionContext {
  kind: "variable" | "prefixed" | "iri" | "word" | "prefix-declaration";
  start: number;
  end: number;
  /** The token's text before the caret, without a leading `?`, `$` or `<`. */
  typed: string;
}

/** An entity found in the dataset (see `TermCompletion` in crates/sparq-text-wasm). */
export interface DatasetTerm {
  iri: string;
  /** What matched. */
  kind: "iri" | "localName" | "label";
  /** The label that matched, or else the entity's best one. */
  label?: string;
  lang?: string;
  /** Typos between what was typed and what matched. */
  edits: number;
}

/** One row of the popup. */
export interface CompletionItem {
  kind: "variable" | "prefix" | "term";
  /** What replaces the token. */
  insert: string;
  /** Shown after `insert`: a prefix's namespace, or a term's label. */
  detail?: string;
}

/** The most rows the popup shows. */
export const MAX_COMPLETIONS = 20;

/** Label characters worth rendering: a label in the data can be any length. */
const MAX_DETAIL = 200;

// A variable name has no hyphen: `?a-1` is a subtraction.
const VARNAME = "[\\p{L}\\p{N}_\\u00B7\\u0300-\\u036F\\u203F-\\u2040\\u{10000}-\\u{EFFFF}]";
const NAME = `(?:${VARNAME}|-)`;
const LOCAL = String.raw`(?:${NAME}|[:%]|\\[_~.\-!$&'()*+,;=/?#@%])`;
const IRI_BEFORE = /<([^\x00-\x20<>"{}|\\^`]*)$/;
const VARIABLE_BEFORE = new RegExp(`(?<![\\p{L}\\p{N}_)>?$])[?$](${VARNAME}*)$`, "u");
const PREFIXED_BEFORE = new RegExp(`(?<![\\p{L}\\p{N}_:?$@-])((?:${NAME}|\\.)*:(?:${LOCAL}|\\.)*)$`, "u");
const WORD_BEFORE = new RegExp(`(?<![\\p{L}\\p{N}_:?$@%-])((?:\\p{L}${NAME}*)?)$`, "u");
const DECLARATION_BEFORE = /(?:^|\s)PREFIX\s+$/i;
const VARIABLE_AFTER = new RegExp(`^${VARNAME}+`, "u");
const PREFIXED_AFTER = new RegExp(`^(?:${LOCAL}|\\.+(?=${LOCAL}))+`, "u");
const IRI_AFTER = /^[^\x00-\x20<>"{}|\\^`]*>?/;
// A PN_LOCAL that needs no escaping. Narrower than the grammar, which is always safe.
const PLAIN_LOCAL =
  /^(?:[A-Za-z0-9_\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u3001-\uD7FF]|%[0-9A-Fa-f]{2})(?:[A-Za-z0-9_\u00C0-\u00D6\u00D8-\u00F6\u00F8-\u02FF\u0370-\u037D\u037F-\u1FFF\u3001-\uD7FF-]|%[0-9A-Fa-f]{2})*$/;

/** Whether text typed after `before` would land in a string or a comment. */
function insideText(before: string): boolean {
  const last = tokenizeSparql(`${before}x`).at(-1);
  return last?.type === "string" || last?.type === "comment";
}

/**
 * The token at `caret`, or `null` inside strings, comments, numbers and other places where
 * nothing can be completed. An empty `word` means the caret is where a new token can start.
 */
export function completionContext(text: string, caret: number): CompletionContext | null {
  const before = text.slice(0, caret);
  const after = text.slice(caret);
  const context = (
    kind: CompletionContext["kind"],
    match: RegExpExecArray,
    rest: RegExp,
  ): CompletionContext | null => {
    const start = caret - match[0].length;
    if (insideText(before.slice(0, start))) return null;
    return { kind, start, end: caret + (rest.exec(after)?.[0].length ?? 0), typed: match[1] };
  };

  // An unfinished IRI first: its `#` would read as a comment. A comparison (`?a <b`) looks the
  // same while it is being typed; offering completions there does no harm.
  let match = IRI_BEFORE.exec(before);
  if (match) return context("iri", match, IRI_AFTER);
  match = VARIABLE_BEFORE.exec(before);
  if (match) return context("variable", match, VARIABLE_AFTER);
  match = PREFIXED_BEFORE.exec(before);
  // An unescaped final dot ends the statement, unless the name continues after the caret.
  if (match && (!/(?<!\\)\.$/.test(match[1]) || PREFIXED_AFTER.test(after))) {
    return match[1].startsWith("_:") ? null : context("prefixed", match, PREFIXED_AFTER);
  }
  match = WORD_BEFORE.exec(before);
  if (!match) return null;
  const declaration = DECLARATION_BEFORE.test(before.slice(0, match.index));
  return context(declaration ? "prefix-declaration" : "word", match, PREFIXED_AFTER);
}

/** Whether typing alone should open the popup here. The shortcut opens it anywhere else. */
export function opensWhileTyping(context: CompletionContext, text: string, caret: number): boolean {
  if (context.end > caret && text[caret] !== ">") return false; // Editing the middle of a name.
  switch (context.kind) {
    case "variable":
    case "prefixed":
    case "prefix-declaration":
      return true;
    case "iri":
    case "word":
      return context.typed.length >= 2;
  }
}

/** The prefixes usable in `query`: its own declarations, then common ones it could declare. */
function knownPrefixes(query: string): PrefixBinding[] {
  const code = tokenizeSparql(query)
    .map((t) => t.type === "comment" || t.type === "string" ? " " : t.text)
    .join("");
  const declared = declaredPrefixBindings(code);
  const labels = new Set(declared.map((b) => b.prefix));
  return [...declared, ...COMMON_PREFIXES.filter((b) => !labels.has(b.prefix))];
}

/** Variables and prefixes that continue the token. */
export function localCompletions(query: string, context: CompletionContext): CompletionItem[] {
  const typed = context.typed.toLowerCase();
  const items: CompletionItem[] = [];
  if (context.kind === "variable" || (context.kind === "word" && typed === "")) {
    const outside = query.slice(0, context.start) + " " + query.slice(context.end);
    // Keep the sigil that was typed; `?x` and `$x` are the same variable.
    const sigil = query[context.start] === "$" && context.kind === "variable" ? "$" : "?";
    const names = tokenizeSparql(outside)
      .filter((t) => t.type === "variable")
      .map((t) => t.text.slice(1));
    for (const name of new Set(names)) {
      if (name.toLowerCase().startsWith(typed) && name !== context.typed) {
        items.push({ kind: "variable", insert: sigil + name });
      }
    }
  }
  const declaring = context.kind === "prefix-declaration";
  if (context.kind === "word" || declaring) {
    for (const { prefix, iri } of declaring ? COMMON_PREFIXES : knownPrefixes(query)) {
      if (!prefix.toLowerCase().startsWith(typed)) continue;
      items.push(
        declaring
          ? { kind: "prefix", insert: `${prefix}: <${iri}>` }
          : { kind: "prefix", insert: `${prefix}:`, detail: iri },
      );
    }
  }
  return items;
}

/** What to look up in the dataset for a token, or `null` when only local items apply. */
export function datasetPrefix(query: string, context: CompletionContext): string | null {
  switch (context.kind) {
    case "variable":
    case "prefix-declaration":
      return null;
    case "prefixed": {
      const colon = context.typed.indexOf(":");
      const label = context.typed.slice(0, colon);
      const binding = knownPrefixes(query).find((b) => b.prefix === label);
      return binding ? binding.iri + context.typed.slice(colon + 1).replace(/\\(.)/g, "$1") : null;
    }
    default:
      return context.typed;
  }
}

/** `iri` as the query would write it: a prefixed name when a known prefix fits, else `<iri>`. */
export function writeIri(query: string, iri: string, preferredPrefix?: string): string | null {
  return shortenIri(knownPrefixes(query), iri, preferredPrefix);
}

function shortenIri(prefixes: PrefixBinding[], iri: string, preferredPrefix?: string): string | null {
  let best: string | null = null;
  let length = -1;
  for (const { prefix, iri: namespace } of prefixes) {
    const local = iri.slice(namespace.length);
    if (!iri.startsWith(namespace) || !PLAIN_LOCAL.test(local)) continue;
    if (prefix === preferredPrefix) return `${prefix}:${local}`;
    if (namespace.length > length) {
      best = `${prefix}:${local}`;
      length = namespace.length;
    }
  }
  return best ?? (isWritableIri(iri) ? `<${iri}>` : null);
}

/** Dataset terms as popup rows, leaving out any that cannot replace the token. */
export function termCompletions(
  query: string,
  context: CompletionContext,
  terms: readonly DatasetTerm[],
): CompletionItem[] {
  const label = context.kind === "prefixed" ? context.typed.slice(0, context.typed.indexOf(":")) : undefined;
  const prefixes = context.kind === "iri" ? [] : knownPrefixes(query);
  const items: CompletionItem[] = [];
  for (const term of terms) {
    let insert: string | null;
    if (context.kind === "iri") {
      insert = isWritableIri(term.iri) ? `<${term.iri}>` : null;
    } else {
      insert = shortenIri(prefixes, term.iri, label);
    }
    if (insert === null || insert === query.slice(context.start, context.end)) continue;
    const detail = term.label === undefined ? undefined
      : [...term.label.slice(0, 2 * MAX_DETAIL)].slice(0, MAX_DETAIL).join("");
    items.push({ kind: "term", insert, detail });
  }
  return items;
}
