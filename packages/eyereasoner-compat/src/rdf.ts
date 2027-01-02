// [FABLE-5] sq-ohnj1 — zero-dependency RDF/JS glue for the eye-js compat layer.
//
// sparq's reasoner reads N3 and answers in canonical N-Triples, or in N3 where the answer has
// rules or formulas; eye-js's `n3reasoner` resolves its Quad[] overloads to RDF/JS `Quad`s. This
// module bridges the two with NO runtime dependency:
//   - `writeQuads`   : RDF/JS Quad[] -> text the reasoner accepts as input. N-Triples, with the
//                      rules and formulas among the quads in N3.
//   - `joinDocuments`: several N3 texts -> one, with the blank nodes of each kept apart.
//   - `parseNTriples`: the reasoner's output -> RDF/JS Quad[].
//   - a minimal RDF/JS `DataFactory` (the term/quad shapes `@rdfjs/types` specifies).

import type {
  BlankNode,
  DefaultGraph,
  DirectionalLanguage,
  Literal,
  NamedNode,
  Quad,
  Quad_Graph,
  Quad_Object,
  Quad_Predicate,
  Quad_Subject,
  Term,
  Variable,
} from '@rdfjs/types';

const XSD_STRING = 'http://www.w3.org/2001/XMLSchema#string';
const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#';
const RDF_FIRST = `${RDF}first`;
const RDF_REST = `${RDF}rest`;
const RDF_NIL = `${RDF}nil`;
const LOG_IMPLIES = 'http://www.w3.org/2000/10/swap/log#implies';

function eq(a: Term | null | undefined, b: Term | null | undefined): boolean {
  if (!a || !b || a.termType !== b.termType) return false;
  if (a.termType === 'Quad') {
    const other = b as Quad;
    return eq(a.subject, other.subject) && eq(a.predicate, other.predicate)
      && eq(a.object, other.object) && eq(a.graph, other.graph);
  }
  if (a.value !== b.value) return false;
  if (a.termType !== 'Literal') return true;
  const other = b as Literal;
  return a.language === other.language && (a.direction || '') === (other.direction || '')
    && a.datatype.value === other.datatype.value;
}

/** Gives a term the RDF/JS `equals`. */
function term<T extends Term>(fields: Omit<T, 'equals'>): T {
  const self = fields as T;
  (self as { equals: unknown }).equals = (o: Term | null | undefined) => eq(self, o);
  return self;
}

function namedNode(value: string): NamedNode {
  return term<NamedNode>({ termType: 'NamedNode', value });
}
function blankNode(value: string): BlankNode {
  return term<BlankNode>({ termType: 'BlankNode', value });
}
function variable(value: string): Variable {
  return term<Variable>({ termType: 'Variable', value });
}
function defaultGraph(): DefaultGraph {
  return term<DefaultGraph>({ termType: 'DefaultGraph', value: '' });
}
function literal(value: string, languageOrDatatype?: string | NamedNode | DirectionalLanguage): Literal {
  let language = '';
  let direction: Literal['direction'] = '';
  let datatype = XSD_STRING;
  if (typeof languageOrDatatype === 'string') {
    language = languageOrDatatype;
  } else if (languageOrDatatype && 'termType' in languageOrDatatype) {
    datatype = languageOrDatatype.value;
  } else if (languageOrDatatype) {
    language = languageOrDatatype.language;
    direction = languageOrDatatype.direction || '';
  }
  if (language) datatype = `${RDF}${direction ? 'dirLangString' : 'langString'}`;
  return term<Literal>({ termType: 'Literal', value, language, direction, datatype: namedNode(datatype) });
}
function quad(
  subject: Quad_Subject,
  predicate: Quad_Predicate,
  object: Quad_Object,
  graph: Quad_Graph = defaultGraph(),
): Quad {
  return term<Quad>({ termType: 'Quad', value: '', subject, predicate, object, graph });
}

/** A minimal RDF/JS `DataFactory` (no external dependency). */
export const dataFactory = { namedNode, blankNode, variable, literal, defaultGraph, quad };

// Term parts with no escape form are validated, never rewritten, so a crafted value cannot end
// its token early and inject statements into the reasoner input. The rules are the N-Triples
// IRIREF characters, BLANK_NODE_LABEL and LANGTAG productions.
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
const IRI_FORBIDDEN = /[\u0000-\u0020<>"{}|^`\\]/;
const PN_CHARS_BASE =
  'A-Za-z\\u00C0-\\u00D6\\u00D8-\\u00F6\\u00F8-\\u02FF\\u0370-\\u037D\\u037F-\\u1FFF'
  + '\\u200C-\\u200D\\u2070-\\u218F\\u2C00-\\u2FEF\\u3001-\\uD7FF\\uF900-\\uFDCF\\uFDF0-\\uFFFD'
  + '\\u{10000}-\\u{EFFFF}';
const PN_NAME = `${PN_CHARS_BASE}_\\-0-9\\u00B7\\u0300-\\u036F\\u203F-\\u2040`;
const PN_CHARS = `${PN_NAME}:`;
const BLANK_NODE_LABEL = new RegExp(`^[${PN_CHARS_BASE}_:0-9](?:[${PN_CHARS}.]*[${PN_CHARS}])?$`, 'u');
const VARIABLE_NAME = new RegExp(`^[${PN_CHARS_BASE}_0-9](?:[${PN_CHARS}.]*[${PN_CHARS}])?$`, 'u');
const LANGTAG_TOKEN = '[a-zA-Z]+(?:-[a-zA-Z0-9]+)*';
const LANGTAG = new RegExp(`^${LANGTAG_TOKEN}$`);
const ECHAR: Record<string, string> = {
  '\b': '\\b', '\t': '\\t', '\n': '\\n', '\f': '\\f', '\r': '\\r', '"': '\\"', '\\': '\\\\',
};

function writeIri(value: string, what: string): string {
  if (IRI_FORBIDDEN.test(value) || LONE_SURROGATE.test(value)) {
    throw new Error(`cannot serialise ${what} ${JSON.stringify(value)} as an N-Triples IRI`);
  }
  return `<${value}>`;
}

/** Serialise one RDF/JS term as an N3 token. */
function writeTerm(t: Term): string {
  switch (t.termType) {
    case 'NamedNode':
      return writeIri(t.value, 'IRI');
    case 'BlankNode':
      if (!BLANK_NODE_LABEL.test(t.value)) {
        throw new Error(`cannot serialise blank node label ${JSON.stringify(t.value)} to N-Triples`);
      }
      return `_:${t.value}`;
    case 'Variable':
      if (!VARIABLE_NAME.test(t.value)) {
        throw new Error(`cannot serialise variable name ${JSON.stringify(t.value)} to N3`);
      }
      return `?${t.value}`;
    case 'Quad':
      return `<<( ${writeTerm(t.subject)} ${writeTerm(t.predicate)} ${writeTerm(t.object)} )>>`;
    case 'Literal': {
      if (LONE_SURROGATE.test(t.value)) {
        throw new Error(`cannot serialise literal ${JSON.stringify(t.value)}: lone surrogate`);
      }
      const lex = `"${t.value.replace(/[\u0000-\u001F\u007F"\\]/g, (c) => ECHAR[c] ?? `\\u${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`)}"`;
      const lang = t.language;
      if (lang) {
        if (!LANGTAG.test(lang)) {
          throw new Error(`cannot serialise language tag ${JSON.stringify(lang)} to N-Triples`);
        }
        const { direction } = t;
        if (direction && direction !== 'ltr' && direction !== 'rtl') {
          throw new Error(`cannot serialise base direction ${JSON.stringify(direction)} to N-Triples`);
        }
        return `${lex}@${lang}${direction ? `--${direction}` : ''}`;
      }
      const dt = t.datatype.value;
      if (dt === XSD_STRING) return lex;
      return `${lex}^^${writeIri(dt, 'datatype IRI')}`;
    }
    default:
      throw new Error(`cannot serialise term of type ${(t as Term).termType} to N3`);
  }
}

/**
 * Serialise RDF/JS quads as a document the reasoner reads: N-Triples, with rules and formulas in
 * N3. Quads hold a formula `{ … }` the way N3.js parses it: a blank node stands for the formula,
 * and the statements inside it have that blank node as their graph.
 *
 * As in eye-js, only the default graph is the document. N3 has no named graphs, so quads in a
 * graph that no statement refers to are left out.
 */
export function writeQuads(quads: Quad[]): string {
  const document: Quad[] = [];
  const formulas = new Map<string, Quad[]>(); // the statements by the label of their graph
  for (const q of quads) {
    if (q.graph.termType === 'DefaultGraph') {
      document.push(q);
    } else if (q.graph.termType === 'BlankNode') {
      const inside = formulas.get(q.graph.value);
      if (inside) inside.push(q);
      else formulas.set(q.graph.value, [q]);
    }
  }
  if (quads.length > 0 && document.length === 0) {
    throw new Error('cannot reason over quads that are all in named graphs: N3 reads only the default graph');
  }

  const open = new Set<string>(); // the formulas around the current term

  /** Writes the statements of one formula, or of the document, whose lists are `list`. */
  const writer = (list: (label: string) => Term[] | undefined) => {
    const write = (t: Term): string => {
      if (t.termType !== 'BlankNode') return writeTerm(t);
      const items = list(t.value);
      if (items) return `( ${items.map(write).join(' ')} )`;
      return formulas.has(t.value) ? formula(t.value) : writeTerm(t);
    };
    // The formula `{}` has no statement that could name it.
    const side = (t: Term): string => {
      const text = write(t);
      return text.startsWith('_:') ? '{}' : text;
    };
    return ({ subject, predicate, object }: Quad): string => {
      const term = predicate.value === LOG_IMPLIES ? side : write;
      return `${term(subject)} ${write(predicate)} ${term(object)} .`;
    };
  };

  const formula = (label: string): string => {
    if (open.has(label)) throw new Error(`cannot serialise formula _:${label}: it contains itself`);
    open.add(label);
    const { list, statements } = lists(formulas.get(label)!);
    const text = `{ ${statements.map(writer(list)).join(' ')} }`;
    open.delete(label);
    return text;
  };

  const { list, statements } = lists(document);
  return statements.map(writer(list)).join('\n');
}

/**
 * The `( … )` lists in one formula or document. Quads spell a list out as rdf:first / rdf:rest
 * cells, which in a rule would be statements to match or to conclude, not a list for a builtin to
 * read, and which in an answer would be missing as facts that are not new.
 * `list` gives the items of the list that starts at a blank node, `statements` is what remains.
 * A cell that nothing refers to stays there, because dropping it would drop a condition of the rule.
 */
function lists(formula: Quad[]): { list: (label: string) => Term[] | undefined; statements: Quad[] } {
  const isCell = ({ subject, predicate }: Quad): boolean => subject.termType === 'BlankNode'
    && (predicate.value === RDF_FIRST || predicate.value === RDF_REST);
  const cells = new Map<string, { first: Term[]; rest: Term[]; used: boolean; whole?: boolean }>();
  for (const q of formula) {
    if (!isCell(q)) continue;
    let cell = cells.get(q.subject.value);
    if (!cell) cells.set(q.subject.value, cell = { first: [], rest: [], used: false });
    cell[q.predicate.value === RDF_FIRST ? 'first' : 'rest'].push(q.object);
  }
  if (cells.size === 0) return { list: () => undefined, statements: formula };

  const cellOf = (t: Term) => (t.termType === 'BlankNode' ? cells.get(t.value) : undefined);
  const use = (t: Term): void => {
    const cell = cellOf(t);
    if (cell) cell.used = true;
    // A triple term names its blank nodes, so this one has to keep its label.
    if (t.termType === 'Quad') [t.subject, t.object].forEach((part) => { use(part); cellOf(part)?.rest.push(part); });
  };
  for (const q of formula) {
    if (!isCell(q)) use(q.subject);
    use(q.object);
  }

  /** Whether the cells from this one on end in rdf:nil, which then holds for each of them. */
  const isWhole = (label: string): boolean => {
    const chain = [];
    let at: Term = blankNode(label);
    let cell = cellOf(at);
    while (cell?.used && cell.whole === undefined && cell.first.length === 1 && cell.rest.length === 1) {
      cell.whole = false; // for a chain that comes back to this cell
      chain.push(cell);
      [at] = cell.rest;
      cell = cellOf(at);
    }
    const whole = cell ? cell.whole === true : at.termType === 'NamedNode' && at.value === RDF_NIL;
    for (const seen of chain) seen.whole = whole;
    return whole;
  };
  const list = (label: string): Term[] | undefined => {
    if (!isWhole(label)) return undefined;
    const items: Term[] = [];
    for (let cell = cells.get(label); cell; cell = cellOf(cell.rest[0])) items.push(cell.first[0]);
    return items;
  };
  return { list, statements: formula.filter((q) => !isCell(q) || !isWhole(q.subject.value)) };
}

/**
 * The index of the `quote` that ends the string starting at `from`, or the end of `text`. A
 * regular expression would need stack for every escape in a long literal.
 */
function closingQuote(text: string, from: number, quote: string): number {
  for (let at = text.indexOf(quote, from); at >= 0; at = text.indexOf(quote, at + 1)) {
    let start = at;
    while (start > from && text[start - 1] === '\\') start -= 1;
    if ((at - start) % 2 === 0) return at;
  }
  return text.length;
}

// Consume whole tokens before looking for another blank node. In the N3 grammar
// (crates/sparq-reason/grammar/n3.shuttle), dots can be internal to a prefixed
// name such as a._:b, but the dot in 42._:b or "a"@en._:b ends a statement.
const PN_PREFIX = `[${PN_CHARS_BASE}](?:[${PN_NAME}.]*[${PN_NAME}])?`;
const PLX = String.raw`(?:%[0-9a-fA-F]{2}|\\[_~.\-!$&'()*+,;=/?#@%])`;
const PN_LOCAL = `(?:[${PN_CHARS_BASE}_:0-9]|${PLX})(?:[${PN_CHARS}.]|${PLX})*`;
const BLANK_LABEL = `[${PN_CHARS_BASE}_0-9](?:[${PN_NAME}.]*[${PN_NAME}])?`;
const NUMBER = String.raw`[+-]?(?:\d+\.(?=[eE])|\d*\.\d+|\d+)(?:[eE][+-]?\d+)?`;
const BLANK_NODE_OR_OPAQUE = new RegExp(
  String.raw`("""|'''|"|')|<[^<>"{}|^\x60\s]*>|#[^\r\n]*`
  + `|@${LANGTAG_TOKEN}|${NUMBER}|\\?[${PN_NAME}]+`
  + `|(?:${PN_PREFIX})?:(?:${PN_LOCAL})?|(_:)(?:${BLANK_LABEL})?`,
  'gu',
);

/** `document` with `prefix` in front of every blank node label. */
function prefixBlankNodes(document: string, prefix: string): string {
  let out = '';
  let copied = 0;
  const tokens = new RegExp(BLANK_NODE_OR_OPAQUE);
  for (let token = tokens.exec(document); token; token = tokens.exec(document)) {
    const [, quote, blank] = token;
    if (quote) {
      tokens.lastIndex = closingQuote(document, tokens.lastIndex, quote) + quote.length;
    } else if (blank) {
      const label = token.index + blank.length;
      out += document.slice(copied, label) + prefix;
      copied = label;
    }
  }
  return out + document.slice(copied);
}

/**
 * Joins several N3 documents into the reasoner's single one. Each document has its own blank
 * nodes, so `_:x` in two of them are two nodes: in every document after the first, the labels get
 * a prefix that no label starts with. A base IRI ends with its document, too.
 */
export function joinDocuments(documents: string[]): string {
  const mark = freshName(documents.length > 1 ? documents.join('\n') : '', '_:', 'd');
  let hasBase = false;
  return documents.map((document, i) => {
    const text = i === 0 ? document : prefixBlankNodes(document, `${mark}${i}_`);
    const base = hasBase ? `@base <file:///data_${i}.n3s> .\n` : '';
    hasBase ||= /\bbase\b/i.test(document);
    return base + text;
  }).join('\n');
}

// ---- Reading the reasoner's output ----

function unescape(s: string): string {
  return s.replace(/\\(u[0-9A-Fa-f]{4}|U[0-9A-Fa-f]{8}|[tbnrf"'\\])/g, (_m, esc) => {
    if (esc[0] === 'u' || esc[0] === 'U') return String.fromCodePoint(parseInt(esc.slice(1), 16));
    return ({ t: '\t', b: '\b', n: '\n', r: '\r', f: '\f', '"': '"', "'": "'", '\\': '\\' } as Record<string, string>)[esc];
  });
}

/** `mark`, made longer until `text` has no name that starts with it. */
function freshName(text: string, sigil: '_:' | '?', mark: string): string {
  let name = mark;
  while (text.includes(sigil + name)) name += mark;
  return name;
}

// One token: 1 punctuation, 2 IRI, 3 blank node, 4 variable, or the start of a literal.
const TOKEN = new RegExp(String.raw`\s*(?:#[^\r\n]*\s*)*(?:`
  + String.raw`(<<\(|<<|\)>>|>>|=>|<=|@forAll|[(){},."])|<([^<>\s]*)>`
  + `|_:([${PN_CHARS}.]+)|\\?([${PN_CHARS}.]+))`, 'yu');
// The end of a literal: 1 language tag, 2 datatype.
const LITERAL_END = /"(?:@([A-Za-z0-9-]+)|\^\^<([^<>\s]*)>)?/y;

/**
 * Parse the reasoner's output into RDF/JS quads: canonical N-Triples, or N3 with full IRIs where
 * the answer has rules or formulas. Those become quads as in N3.js: a blank node stands for the
 * formula and is the graph of the statements inside it, and a list is its rdf:first / rdf:rest
 * cells. It is not a general Turtle or N3 parser.
 */
export function parseNTriples(text: string): Quad[] {
  const out: Quad[] = [];
  const mark = freshName(text, '_:', 'n3');
  let generated = 0;
  let at = 0;

  const next = (): RegExpExecArray | undefined => {
    TOKEN.lastIndex = at;
    const token = TOKEN.exec(text);
    if (token) at = TOKEN.lastIndex;
    else if (/^\s*(?:#[^\r\n]*\s*)*$/.test(text.slice(at))) return undefined;
    else throw new Error(`unexpected text at ${at} in: ${text.slice(at, at + 80)}`);
    return token;
  };
  const expect = (mark: string): void => {
    if (next()?.[1] !== mark) throw new Error(`expected '${mark}' before ${at} in: ${text.slice(Math.max(0, at - 80), at)}`);
  };

  /** Reads statements up to `}` or the end. `universals` are the IRIs that `@forAll` binds. */
  const statements = (graph: Quad_Graph, outer: Map<string, Variable>): void => {
    const universals = new Map(outer);

    const read = (token = next()): Term => {
      if (!token) throw new Error(`unexpected end of: ${text.slice(-80)}`);
      const [, punctuation, iri, label, name] = token;
      if (iri !== undefined) return universals.get(unescape(iri)) ?? namedNode(unescape(iri));
      // A label belongs to its formula, so the same one outside is another node.
      if (label !== undefined) return blankNode(graph.value ? `${graph.value}.${label}` : label);
      if (name !== undefined) return variable(name);
      if (punctuation === '"') {
        const lexical = text.slice(at, closingQuote(text, at, '"'));
        LITERAL_END.lastIndex = at + lexical.length;
        const end = LITERAL_END.exec(text);
        if (!end) throw new Error(`unterminated literal at ${at} in: ${text.slice(at, at + 80)}`);
        at = LITERAL_END.lastIndex;
        const [, language, datatype] = end;
        if (datatype !== undefined) return literal(unescape(lexical), namedNode(unescape(datatype)));
        const [tag, direction] = (language ?? '').split('--') as [string, DirectionalLanguage['direction']];
        return literal(unescape(lexical), { language: tag, direction });
      }
      if (punctuation === '{') {
        const formula = blankNode(`${mark}${generated++}`);
        statements(formula, universals);
        expect('}');
        return formula;
      }
      if (punctuation === '(') {
        const items: Term[] = [];
        for (let item = next(); item?.[1] !== ')'; item = next()) items.push(read(item));
        const cells: Quad[] = [];
        const head = items.reduceRight<NamedNode | BlankNode>((rest, item) => {
          const cell = blankNode(`${mark}${generated++}`);
          cells.push(
            quad(cell, namedNode(RDF_REST), rest, graph),
            quad(cell, namedNode(RDF_FIRST), item as Quad_Object, graph),
          );
          return cell;
        }, namedNode(RDF_NIL));
        for (let i = cells.length - 1; i >= 0; i--) out.push(cells[i]);
        return head;
      }
      if (punctuation === '<<(' || punctuation === '<<') {
        const [s, p, o] = [read(), read(), read()];
        expect(punctuation === '<<' ? '>>' : ')>>');
        return quad(s as Quad_Subject, p as Quad_Predicate, o as Quad_Object);
      }
      throw new Error(`unexpected '${punctuation}' before ${at} in: ${text.slice(Math.max(0, at - 80), at)}`);
    };

    for (;;) {
      const start = at;
      const token = next();
      if (!token) return;
      if (token[1] === '}') {
        at = start;
        return;
      }
      if (token[1] === '@forAll') {
        for (let t = next(); t?.[1] !== '.'; t = next()) {
          if (!t) throw new Error(`unexpected end of: ${text.slice(-80)}`);
          if (t[2] !== undefined) universals.set(unescape(t[2]), variable(`${forAll}${generated++}`));
        }
        continue;
      }
      const left = read(token);
      const verb = next();
      const arrow = verb?.[1] === '=>' || verb?.[1] === '<=';
      const predicate = arrow ? namedNode(LOG_IMPLIES) : read(verb);
      const right = read();
      const [subject, object] = verb?.[1] === '<=' ? [right, left] : [left, right];
      out.push(quad(subject as Quad_Subject, predicate as Quad_Predicate, object as Quad_Object, graph));
      expect('.');
    }
  };

  const forAll = freshName(text, '?', 'x');
  statements(defaultGraph(), new Map());
  if (next()) throw new Error(`unexpected '}' before ${at} in: ${text.slice(Math.max(0, at - 80), at)}`);
  return out;
}
