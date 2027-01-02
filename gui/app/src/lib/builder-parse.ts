// (#2700) Reads SPARQL back onto the query builder's canvas. It accepts the queries
// builder-sparql.ts writes, plus small variations in spelling (other prefixes, `;` and `,`
// lists, spacing). Everything else is refused with the reason: a query is either shown whole or
// not shown, never shown with a part missing.

import { isPrefixLabel } from "@sparq/client";

import {
  addNode,
  AGGREGATE_FUNCTIONS,
  COMPARE_OPERATORS,
  emptyModel,
  isNameChar,
  newId,
  REQUIRED,
  type BuilderModel,
  type Condition,
  type FilterValue,
  type LiteralValue,
  type NodeTerm,
  type PredicateTerm,
  type Statement,
} from "./builder-model.js";
import { layOut } from "./builder-layout.js";
import { generateQuery, isQueryIri, XSD } from "./builder-sparql.js";
import { RDF_TYPE } from "./explore-query.js";

export type ParsedQuery =
  /** `comments`: the text has comments, which the canvas cannot hold. */
  | { ok: true; model: BuilderModel; comments: boolean }
  | { ok: false; reason: string };

type Token =
  | { kind: "word" | "punctuation" | "variable" | "iri" | "string" | "language"; text: string; line: number }
  | { kind: "name"; prefix: string; local: string; text: string; line: number }
  | { kind: "number"; text: string; datatype: string; line: number }
  | { kind: "end"; text: string; line: number };

class Refusal extends Error {}

/**
 * Longer queries stay text. A canvas of several hundred parts helps nobody, and the text is read
 * again at every key press.
 */
const MAX_TOKENS = 1000;
/** Checked before any token is read: matching a string of millions of characters overflows the stack. */
const MAX_LENGTH = 100_000;
const TOO_LONG = "The query is too long to show on the canvas.";

// ── Tokens ──────────────────────────────────────────────────────────────────────────────────

const ESCAPES: Record<string, string> = {
  t: "\t", b: "\b", n: "\n", r: "\r", f: "\f", '"': '"', "'": "'", "\\": "\\",
};
const PUNCTUATION = ["^^", "&&", "!=", "<=", ">=", "{", "}", "(", ")", ".", ";", ",", "*", "=", "<", ">", "!"];

function unescapeString(body: string, line: number): string {
  return body.replace(/\\(u[0-9A-Fa-f]{4}|U[0-9A-Fa-f]{8}|[\s\S])/g, (_, escape: string) => {
    if (escape.length > 1) {
      const code = parseInt(escape.slice(1), 16);
      if (code <= 0x10ffff && (code < 0xd800 || code > 0xdfff)) return String.fromCodePoint(code);
    } else if (escape in ESCAPES) {
      return ESCAPES[escape];
    }
    throw new Refusal(`Line ${line} has the escape “\\${escape}”, which is not valid.`);
  });
}

function tokenize(text: string): { tokens: Token[]; comments: boolean } {
  if (text.length > MAX_LENGTH) throw new Refusal(TOO_LONG);
  const tokens: Token[] = [];
  let comments = false;
  let line = 1;
  let i = 0;
  const match = (pattern: RegExp): RegExpExecArray | null => {
    pattern.lastIndex = i;
    return pattern.exec(text);
  };
  const nameEnd = (from: number, prefix: boolean): number => {
    let j = from;
    while (j < text.length) {
      const char = String.fromCodePoint(text.codePointAt(j)!);
      if (!isNameChar(char) && !(prefix && /[.\-\u00B7\u0300-\u036F\u203F-\u2040]/u.test(char))) break;
      j += char.length;
    }
    return j;
  };
  // Where the run of name characters around `i` ends. Kept, so that a long run is read once.
  let runEnd = 0;
  while (i < text.length) {
    const start = i;
    const at = { line };
    const space = match(/[ \t\r\n]+/y);
    if (space) {
      line += space[0].split(/\r\n?|\n/).length - 1;
      i += space[0].length;
      continue;
    }
    const comment = match(/#[^\r\n]*/y);
    if (comment) {
      comments = true;
      i += comment[0].length;
      continue;
    }
    if (tokens.length >= MAX_TOKENS) throw new Refusal(TOO_LONG);
    const iri = match(/<((?:[^\u0000-\u0020<>"{}|^`\\]|\\u[0-9A-Fa-f]{4}|\\U[0-9A-Fa-f]{8})*)>/y);
    if (iri) {
      tokens.push({ kind: "iri", text: unescapeString(iri[1], line), ...at });
      i += iri[0].length;
      continue;
    }
    if (match(/"""|'''/y)) throw new Refusal(`The long string on line ${line} is not supported on the canvas.`);
    const string = match(/"((?:[^"\\\r\n]|\\.)*)"|'((?:[^'\\\r\n]|\\.)*)'/y);
    if (string) {
      tokens.push({ kind: "string", text: unescapeString(string[1] ?? string[2], line), ...at });
      i += string[0].length;
      continue;
    }
    const language = match(/@([A-Za-z]+(?:-[A-Za-z0-9]+)*)(?![A-Za-z0-9-])/y);
    if (language) {
      tokens.push({ kind: "language", text: language[1], ...at });
      i += language[0].length;
      continue;
    }
    const number = match(/[+-]?(?:([0-9]+\.[0-9]*|\.?[0-9]+)[eE][+-]?[0-9]+|[0-9]*\.[0-9]+|[0-9]+)/y);
    if (number) {
      const type = /[eE]/.test(number[0]) ? "double" : number[0].includes(".") ? "decimal" : "integer";
      tokens.push({ kind: "number", text: number[0], datatype: XSD + type, ...at });
      i += number[0].length;
      continue;
    }
    if (/[?$]/.test(text[i])) {
      const end = nameEnd(i + 1, false);
      if (end === i + 1) throw new Refusal(`“${text[i]}” on line ${line} is not supported on the canvas.`);
      tokens.push({ kind: "variable", text: text.slice(i + 1, end), ...at });
      i = end;
      continue;
    }
    if (i >= runEnd) runEnd = nameEnd(i, true);
    const prefixEnd = runEnd;
    if (text[i] !== "." && text[prefixEnd] === ":") {
      if (text.slice(i, prefixEnd) === "_") {
        throw new Refusal(`The blank node on line ${line} cannot be shown on the canvas. Use a variable.`);
      }
      const local = localName(text, prefixEnd + 1);
      i = prefixEnd + 1 + local.length;
      tokens.push({
        kind: "name",
        prefix: text.slice(start, prefixEnd),
        local: local.replace(/\\(.)/g, "$1"),
        text: text.slice(start, i),
        ...at,
      });
      continue;
    }
    const word = match(/[A-Za-z][A-Za-z0-9_]*/y);
    if (word) {
      tokens.push({ kind: "word", text: word[0], ...at });
      i += word[0].length;
      continue;
    }
    const punctuation = PUNCTUATION.find((p) => text.startsWith(p, i));
    if (!punctuation) {
      const char = String.fromCodePoint(text.codePointAt(i)!);
      throw new Refusal(`“${char}” on line ${line} is not supported on the canvas.`);
    }
    tokens.push({ kind: "punctuation", text: punctuation, ...at });
    i += punctuation.length;
  }
  tokens.push({ kind: "end", text: "the end", line });
  return { tokens, comments };
}

/** The local part of a prefixed name at `from`: it may hold dots, but not end in one. */
function localName(text: string, from: number): string {
  let end = from;
  let j = from;
  while (j < text.length) {
    const char = String.fromCodePoint(text.codePointAt(j)!);
    const escape = /^(?:\\[_~.\-!$&'()*+,;=/?#@%]|%[0-9A-Fa-f]{2})/.exec(text.slice(j, j + 3));
    if (escape) j += escape[0].length;
    else if (isNameChar(char) || char === ":" || (char === "-" && j > from)) j += char.length;
    else if (char === "." && j > from) {
      j++;
      continue;
    } else break;
    end = j;
  }
  return text.slice(from, end);
}

// ── Grammar ─────────────────────────────────────────────────────────────────────────────────

class Parser {
  private at = 0;
  private model: BuilderModel = { ...emptyModel(), limit: null };
  private readonly prefixes = new Map<string, string>();
  private readonly nodeIds = new Map<string, string>();

  constructor(private readonly tokens: Token[]) {}

  parse(): BuilderModel {
    while (this.word("PREFIX")) {
      const name = this.next();
      if (name.kind !== "name" || name.local !== "" || !isPrefixLabel(name.prefix)) throw this.refuse(name);
      const iri = this.next();
      if (iri.kind !== "iri" || !isQueryIri(iri.text)) throw this.refuse(iri);
      if (this.prefixes.has(name.prefix)) {
        throw new Refusal(`The prefix “${name.prefix}:” is declared twice.`);
      }
      this.prefixes.set(name.prefix, iri.text);
    }
    this.model.prefixes = [...this.prefixes].map(([prefix, iri]) => ({ prefix, iri }));
    const form = this.next();
    if (isWord(form, "BASE")) throw this.refuse(form);
    if (!isWord(form, "SELECT")) throw this.refuse(form, "Only SELECT queries can be shown on the canvas.");
    const selected = this.selectClause();
    this.word("WHERE");
    this.expect("{");
    if (this.word("GRAPH")) {
      const graph = this.next();
      this.model.graph = this.iriOf(graph) ?? this.fail(graph, "Only one named graph, by its IRI, can be shown.");
      this.expect("{");
      this.groupBody(REQUIRED);
      this.punctuation(".");
    } else {
      this.groupBody(REQUIRED);
    }
    if (this.model.graph !== null) this.expect("}");
    this.solutionModifiers();
    const rest = this.next();
    if (rest.kind !== "end") throw this.refuse(rest);
    this.applySelect(selected);
    return this.model;
  }

  // Tokens

  private peek(ahead = 0): Token {
    return this.tokens[Math.min(this.at + ahead, this.tokens.length - 1)];
  }

  private next(): Token {
    const token = this.peek();
    this.at++;
    return token;
  }

  private word(text: string): boolean {
    if (!isWord(this.peek(), text)) return false;
    this.at++;
    return true;
  }

  private punctuation(text: string): boolean {
    if (!isPunctuation(this.peek(), text)) return false;
    this.at++;
    return true;
  }

  private expect(text: string): void {
    const token = this.next();
    if (!isPunctuation(token, text)) throw this.refuse(token);
  }

  private refuse(token: Token, reason?: string): Refusal {
    if (reason !== undefined) return new Refusal(reason);
    if (token.kind === "end") return new Refusal("The query is not complete.");
    const shown = token.kind === "variable" ? `?${token.text}` : token.text;
    return new Refusal(`“${shown}” on line ${token.line} cannot be shown on the canvas.`);
  }

  private fail(token: Token, reason?: string): never {
    throw this.refuse(token, reason);
  }

  // Terms

  /** The IRI a token writes, or null when it is not one. */
  private iriOf(token: Token): string | null {
    let iri: string;
    if (token.kind === "iri") iri = token.text;
    else if (token.kind === "name") {
      const namespace = this.prefixes.get(token.prefix);
      if (namespace === undefined) throw new Refusal(`The prefix “${token.prefix}:” is not declared.`);
      iri = namespace + token.local;
    } else return null;
    if (!isQueryIri(iri)) throw new Refusal(`“${iri}” on line ${token.line} is not a full IRI.`);
    return iri;
  }

  /** The literal starting at `token`, or null when it does not start one. */
  private literalFrom(token: Token): LiteralValue | null {
    if (token.kind === "number") return { value: token.text, datatype: token.datatype };
    if (token.kind === "word" && /^(?:true|false)$/i.test(token.text)) {
      return { value: token.text.toLowerCase(), datatype: `${XSD}boolean` };
    }
    if (token.kind !== "string") return null;
    if (this.peek().kind === "language") return { value: token.text, language: this.next().text };
    if (!this.punctuation("^^")) return { value: token.text };
    const type = this.next();
    const datatype = this.iriOf(type) ?? this.fail(type);
    return datatype === `${XSD}string` ? { value: token.text } : { value: token.text, datatype };
  }

  private nodeTerm(): NodeTerm {
    const token = this.next();
    if (token.kind === "variable") return { kind: "variable", name: token.text };
    const iri = this.iriOf(token);
    if (iri !== null) return { kind: "iri", iri };
    const literal = this.literalFrom(token);
    if (literal !== null) return { kind: "literal", ...literal };
    throw this.refuse(token);
  }

  /** The canvas node of a term. Equal literals stay apart: they are values, not things. */
  private nodeFor(term: NodeTerm): string {
    const key = term.kind === "variable" ? `?${term.name}` : term.kind === "iri" ? `<${term.iri}` : null;
    const existing = key === null ? undefined : this.nodeIds.get(key);
    if (existing !== undefined) return existing;
    const added = addNode(this.model, term);
    this.model = added.model;
    if (key !== null) this.nodeIds.set(key, added.id);
    return added.id;
  }

  private variableName(): string {
    const token = this.next();
    return token.kind === "variable" ? token.text : this.fail(token);
  }

  // Pattern

  /** The inside of `{ … }`, up to and including the closing brace. */
  private groupBody(group: string): void {
    // Where an OPTIONAL stands can change the results, so what follows one must be another.
    let optionalSeen = false;
    for (;;) {
      const token = this.peek();
      if (this.punctuation("}")) return;
      if (this.word("FILTER")) {
        this.filter(group);
        this.punctuation(".");
      } else if (group === REQUIRED && isPunctuation(token, "{")) {
        if (optionalSeen) throw this.refuse(token, "A UNION after an OPTIONAL cannot be shown on the canvas.");
        this.union();
        this.punctuation(".");
      } else if (group === REQUIRED && this.word("OPTIONAL")) {
        optionalSeen = true;
        this.expect("{");
        const id = newId(this.model);
        this.model = { ...this.model, groups: [...this.model.groups, { id, kind: "optional" }] };
        this.groupBody(id);
        this.punctuation(".");
      } else {
        if (optionalSeen && token.kind !== "word") {
          throw this.refuse(token, "Statements after an OPTIONAL cannot be shown on the canvas.");
        }
        this.triples(group);
      }
    }
  }

  private union(): void {
    const id = newId(this.model);
    const branches: string[] = [];
    const n = Number(id.slice(1));
    const slot = this.model.groups.length;
    const save = () => {
      const groups = [...this.model.groups];
      groups[slot] = { id, kind: "union", branches: [...branches] };
      this.model = { ...this.model, groups };
    };
    do {
      this.expect("{");
      const branch = branches.length === 0 ? `i${n + 1}` : newId(this.model);
      branches.push(branch);
      save();
      this.groupBody(branch);
    } while (this.word("UNION"));
    if (branches.length < 2) throw new Refusal("A nested { … } group cannot be shown on the canvas.");
  }

  private triples(group: string): void {
    const first = this.peek();
    const subject = this.nodeTerm();
    if (subject.kind === "literal") throw this.refuse(first);
    const from = this.nodeFor(subject);
    for (;;) {
      const predicate = this.predicate();
      do {
        const object = this.nodeTerm();
        const isClass = predicate.kind === "iri" && predicate.iri === RDF_TYPE && object.kind === "iri";
        const to = isClass ? "" : this.nodeFor(object);
        const id = newId(this.model);
        const statement: Statement = isClass
          ? { id, kind: "class", node: from, iri: object.iri, group }
          : { id, kind: "link", from, to, predicate, group };
        this.model = { ...this.model, statements: [...this.model.statements, statement] };
      } while (this.punctuation(","));
      if (!isPunctuation(this.peek(), ";")) break;
      // `;` may be repeated, and may end the list.
      while (this.punctuation(";")) continue;
      if (isPunctuation(this.peek(), ".") || isPunctuation(this.peek(), "}") || this.startsPart(this.peek())) break;
    }
    if (!this.punctuation(".") && !isPunctuation(this.peek(), "}") && !this.startsPart(this.peek())) {
      throw this.refuse(this.peek());
    }
  }

  /** What may follow a triple without a dot between them. */
  private startsPart(token: Token): boolean {
    return isPunctuation(token, "{") || isWord(token, "FILTER") || isWord(token, "OPTIONAL");
  }

  private predicate(): PredicateTerm {
    const token = this.next();
    if (token.kind === "variable") return { kind: "variable", name: token.text };
    if (token.kind === "word" && token.text === "a") return { kind: "iri", iri: RDF_TYPE };
    const iri = this.iriOf(token);
    return iri === null ? this.fail(token) : { kind: "iri", iri };
  }

  // Filters

  private filter(group: string): void {
    const add = ({ variable, condition }: { variable: string; condition: Condition }) => {
      const id = newId(this.model);
      this.model = { ...this.model, filters: [...this.model.filters, { id, variable, condition, group }] };
    };
    if (!this.punctuation("(")) {
      // Without brackets SPARQL allows a function call only.
      const token = this.peek();
      const read = this.condition();
      if (token.kind !== "word" || read.condition.kind === "datatype") throw this.refuse(token);
      add(read);
      return;
    }
    do add(this.condition());
    while (this.punctuation("&&"));
    this.expect(")");
  }

  private condition(): { variable: string; condition: Condition } {
    const token = this.next();
    if (token.kind === "variable") {
      const operator = this.next();
      const compare = COMPARE_OPERATORS.find((o) => isPunctuation(operator, o));
      if (compare === undefined) throw this.refuse(operator);
      return {
        variable: token.text,
        condition: { kind: "compare", operator: compare, value: this.filterValue() },
      };
    }
    const negated = isPunctuation(token, "!");
    const name = negated ? this.next() : token;
    const call = name.kind === "word" ? name.text.toUpperCase() : "";
    if (negated && call !== "BOUND") throw this.refuse(name);
    switch (call) {
      case "BOUND":
        return { variable: this.wrapped([]), condition: { kind: "bound", present: !negated } };
      case "DATATYPE": {
        const variable = this.wrapped([]);
        this.expect("=");
        const type = this.next();
        return { variable, condition: { kind: "datatype", iri: this.iriOf(type) ?? this.fail(type) } };
      }
      case "LANGMATCHES": {
        this.expect("(");
        const variable = this.wrapped(["LANG"]);
        this.expect(",");
        const range = this.plainString();
        this.expect(")");
        return { variable, condition: { kind: "language", range } };
      }
      case "CONTAINS":
      case "STRSTARTS":
      case "STRENDS": {
        const match = call === "CONTAINS" ? "contains" : call === "STRSTARTS" ? "starts" : "ends";
        this.expect("(");
        const ignoreCase = isWord(this.peek(), "LCASE");
        const variable = this.wrapped(ignoreCase ? ["LCASE", "STR"] : ["STR"]);
        this.expect(",");
        if (ignoreCase) {
          if (!this.word("LCASE")) throw this.refuse(this.peek());
          this.expect("(");
        }
        const text = this.plainString();
        if (ignoreCase) this.expect(")");
        this.expect(")");
        return { variable, condition: { kind: "text", match, text, ignoreCase } };
      }
      default:
        throw this.refuse(name);
    }
  }

  /** The variable inside `F(G(?x))` for the functions given, or inside `(?x)` for none. */
  private wrapped(functions: string[]): string {
    for (const fn of functions) {
      if (!this.word(fn)) throw this.refuse(this.peek());
      this.expect("(");
    }
    if (functions.length === 0) this.expect("(");
    const name = this.variableName();
    for (let i = 0; i < Math.max(1, functions.length); i++) this.expect(")");
    return name;
  }

  private plainString(): string {
    const token = this.next();
    const literal = token.kind === "string" ? this.literalFrom(token) : null;
    if (!literal || literal.language !== undefined || literal.datatype !== undefined) throw this.refuse(token);
    return literal.value;
  }

  private filterValue(): FilterValue {
    const token = this.next();
    const iri = this.iriOf(token);
    if (iri !== null) return { kind: "iri", iri };
    const literal = this.literalFrom(token);
    return literal === null ? this.fail(token) : { kind: "literal", ...literal };
  }

  // Select and modifiers

  private selectClause(): { all: boolean; columns: string[] } {
    if (this.word("DISTINCT")) this.model.distinct = true;
    if (this.punctuation("*")) return { all: true, columns: [] };
    const columns: string[] = [];
    for (;;) {
      const token = this.peek();
      if (token.kind === "variable") {
        if (this.model.aggregates.length > 0) {
          throw this.refuse(token, "Grouped columns must come before the calculated ones to be shown on the canvas.");
        }
        columns.push(this.variableName());
      } else if (this.punctuation("(")) {
        this.aggregate();
      } else {
        if (columns.length + this.model.aggregates.length === 0) throw this.refuse(token);
        return { all: false, columns };
      }
    }
  }

  private aggregate(): void {
    const token = this.next();
    const fn = AGGREGATE_FUNCTIONS.find((f) => isWord(token, f));
    if (!fn) throw this.refuse(token);
    this.expect("(");
    const distinct = this.word("DISTINCT");
    const variable = fn === "COUNT" && this.punctuation("*") ? null : this.variableName();
    this.expect(")");
    if (!this.word("AS")) throw this.refuse(this.peek());
    const alias = this.variableName();
    this.expect(")");
    const id = newId(this.model);
    this.model.aggregates = [...this.model.aggregates, { id, fn, distinct, variable, alias }];
  }

  private solutionModifiers(): void {
    if (this.word("GROUP")) {
      if (!this.word("BY")) throw this.refuse(this.peek());
      do this.model.groupBy = [...this.model.groupBy, this.variableName()];
      while (this.peek().kind === "variable");
    }
    if (this.word("ORDER")) {
      if (!this.word("BY")) throw this.refuse(this.peek());
      let more = true;
      while (more) {
        const token = this.next();
        const descending = isWord(token, "DESC");
        let variable: string;
        if (descending || isWord(token, "ASC")) variable = this.wrapped([]);
        else variable = token.kind === "variable" ? token.text : this.fail(token);
        this.model.orderBy = [...this.model.orderBy, { variable, descending }];
        const next = this.peek();
        more = next.kind === "variable" || isWord(next, "ASC") || isWord(next, "DESC");
      }
    }
    if (this.word("LIMIT")) {
      const token = this.next();
      if (token.kind !== "number" || !/^[0-9]+$/.test(token.text)) throw this.refuse(token);
      this.model.limit = Number(token.text);
    }
  }

  private applySelect({ all, columns }: { all: boolean; columns: string[] }): void {
    const { groupBy, aggregates } = this.model;
    const every = generateQuery({ ...this.model, groupBy: [], aggregates: [], columns: [] }).columns;
    this.model.columns = every;
    if (groupBy.length === 0 && aggregates.length === 0) {
      if (all) return;
      const lost = columns.find((name, i) => !every.includes(name) || columns.indexOf(name) !== i);
      if (lost !== undefined) {
        throw new Refusal(`The column ?${lost} is listed twice or is not in the pattern.`);
      }
      this.model.columns = columns;
      return;
    }
    if (all || columns.length !== groupBy.length || columns.some((c, i) => c !== groupBy[i])) {
      throw new Refusal("To be shown on the canvas, a grouped query must return its GROUP BY variables, in that order, then the calculated columns.");
    }
  }
}

function isWord(token: Token, text: string): boolean {
  return token.kind === "word" && token.text.toUpperCase() === text;
}

function isPunctuation(token: Token, text: string): boolean {
  return token.kind === "punctuation" && token.text === text;
}

const termKey = (term: NodeTerm) => JSON.stringify(term);

/**
 * The model for `text`, or why it has none. Nodes that `previous` also has keep their place.
 */
export function parseQuery(text: string, previous?: BuilderModel): ParsedQuery {
  let model: BuilderModel;
  let comments: boolean;
  try {
    const read = tokenize(text);
    comments = read.comments;
    model = new Parser(read.tokens).parse();
  } catch (error) {
    if (error instanceof Refusal) return { ok: false, reason: error.message };
    throw error;
  }
  // The last word: if the builder would leave any part of this out, it did not understand it.
  const [first] = generateQuery(model).omitted;
  if (first) return { ok: false, reason: first.message };

  const places = [...(previous?.nodes ?? [])];
  const known = new Map<string, { x: number; y: number }>();
  for (const node of model.nodes) {
    // Each place is used once: equal literals are separate nodes.
    const i = places.findIndex((p) => termKey(p.term) === termKey(node.term));
    if (i < 0) continue;
    const [{ x, y }] = places.splice(i, 1);
    known.set(node.id, { x, y });
  }
  const links = model.statements.filter((s) => s.kind === "link");
  const placed = layOut(model.nodes.map((n) => n.id), links, known);
  return {
    ok: true,
    comments,
    model: { ...model, nodes: model.nodes.map((n) => ({ ...n, ...placed.get(n.id)! })) },
  };
}
