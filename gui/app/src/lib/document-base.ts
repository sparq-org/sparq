// Gives a document that was fetched its own address as base, which short IRIs like `<#me>` need
// (RFC 3986, 5.1.3). Written into the text, since neither loader takes a base for a whole dataset.
// Loaded on first use.

type Span = readonly [start: number, end: number];
type Insertion = readonly [at: number, text: string];

/** `text` with `url` as its base. A base that the document names itself still wins. */
export function withDocumentBase(text: string, format: string, url: string): string {
  if (!/^https?:/i.test(url)) return text;
  const base = baseIri(url);
  if (format === "turtle" || format === "trig") {
    // On the first line, so that the line numbers in error messages stay right.
    return `@base <${base}> . ${text}`;
  }
  return format === "jsonld" ? withContextBase(text, base) : text;
}

/** The address without its fragment, and without the characters that no IRI may contain. */
function baseIri(url: string): string {
  return new URL(url).href
    .replace(/#.*$/s, "")
    .replace(/[<>"{}|\\^`]/g, (char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`);
}

function withContextBase(text: string, base: string): string {
  let document: unknown;
  try {
    document = JSON.parse(text);
  } catch {
    return text; // The loader says what is wrong with it.
  }
  if (typeof document !== "object" || document === null) return text;
  // Edited as text, since writing `document` out again would round large numbers.
  const start = text.search(/[[{]/);
  const nodes = text[start] === "[" ? items(text, start).map(([from]) => from) : [start];
  const context = JSON.stringify({ "@base": base });
  let result = "";
  let copied = 0;
  for (const node of nodes.filter((from) => text[from] === "{")) {
    for (const [at, insertion] of contextInsertions(text, node, context)) {
      result += text.slice(copied, at) + insertion;
      copied = at;
    }
  }
  return result + text.slice(copied);
}

/** What puts `context` before the contexts of the object at `node`. */
function contextInsertions(text: string, node: number, context: string): Insertion[] {
  const members = items(text, node);
  // Of two members with the same name, JSON keeps the last.
  const member = members
    .filter(([key]) => JSON.parse(text.slice(key, stringEnd(text, key))) === "@context")
    .at(-1);
  if (!member) return [[node + 1, `"@context":${context}${members.length > 0 ? "," : ""}`]];

  const end = member[1];
  const value = text.indexOf(":", stringEnd(text, member[0])) + 1;
  const start = value + text.slice(value).search(/\S/);
  const list = text[start] === "[";
  const contexts = list ? items(text, start) : [[start, end] as const];
  // `null` forgets the contexts before it, and with them the base.
  const nulls = contexts.map(([from, to]) => text.slice(from, to)).lastIndexOf("null") + 1;
  const insertion: Insertion =
    nulls < contexts.length
      ? [contexts[nulls][0], `${context},`]
      : [contexts.at(-1)?.[1] ?? start + 1, `${contexts.length > 0 ? "," : ""}${context}`];
  return list ? [insertion] : [[start, "["], insertion, [end, "]"]];
}

/** The items of the array, or the members of the object, that starts at `from` in valid JSON. */
function items(text: string, from: number): Span[] {
  const spans: Span[] = [];
  let depth = 0;
  let start = -1;
  let end = from;
  for (let at = from + 1; ; at++) {
    const char = text[at];
    if (/\s/.test(char)) continue;
    const closes = char === "]" || char === "}";
    if (depth === 0 && (closes || char === ",")) {
      if (start !== -1) spans.push([start, end]);
      if (closes) return spans;
      start = -1;
      continue;
    }
    if (start === -1) start = at;
    if (closes) depth--;
    else if (char === "[" || char === "{") depth++;
    else if (char === '"') at = stringEnd(text, at) - 1;
    end = at + 1;
  }
}

/** The end of the string that starts at `from`. */
function stringEnd(text: string, from: number): number {
  let at = from + 1;
  while (text[at] !== '"') at += text[at] === "\\" ? 2 : 1;
  return at + 1;
}
