/**
 * SPARQL-side helpers: converting SPARQL 1.1 JSON result terms to RDF/JS
 * terms, serialising RDF/JS terms to SPARQL/N-Triples syntax, and a small
 * token scanner to detect the query form (SELECT/ASK/…) without a parser.
 */
import type * as RDF from '@rdfjs/types';
import { BlankNode, DataFactory, Literal, NamedNode, Quad } from './terms.js';

// --- SPARQL 1.1 JSON results → RDF/JS terms -----------------------------------------------------

export interface SparqlJsonTerm {
  type: 'uri' | 'literal' | 'typed-literal' | 'bnode';
  value: string;
  'xml:lang'?: string;
  /**
   * RDF 1.2 base direction of a directional language-tagged literal
   * (`"x"@en--ltr`). SPARQL 1.2 JSON results keep it separate from
   * `xml:lang`; sparq's engine emits the same split (`its:dir`).
   */
  'its:dir'?: 'ltr' | 'rtl';
  datatype?: string;
}

export interface SparqlJsonResults {
  head: { vars?: string[] };
  results?: { bindings: Record<string, SparqlJsonTerm>[] };
  boolean?: boolean;
}

type JsonRow = Record<string, SparqlJsonTerm>;
type TermType = SparqlJsonTerm['type'];

export function termFromSparqlJson(term: SparqlJsonTerm): RDF.Term {
  const type = term.type;
  if (type === 'literal' || type === 'typed-literal') {
    if (term['xml:lang'] !== undefined) {
      return new Literal(term.value, { language: term['xml:lang'], direction: term['its:dir'] });
    }
    return rdfTerm(type, term.value, term.datatype);
  }
  return rdfTerm(type, term.value);
}

function rdfTerm(type: TermType, value: string, datatype?: string): RDF.Term {
  switch (type) {
    case 'uri':
      return new NamedNode(value);
    case 'bnode':
      return new BlankNode(value);
    case 'literal':
    case 'typed-literal': // legacy alias emitted by some endpoints
      return datatype === undefined ? new Literal(value) : new Literal(value, new NamedNode(datatype));
    default:
      throw new Error(`unsupported SPARQL JSON term type: ${type}`);
  }
}

// A datatype IRI or the language options accepted by Literal.
type LiteralAnnotation = string | { language: string; direction?: SparqlJsonTerm['its:dir'] };

// Only rows matched by the same complete pattern can share an entry order.
// Keep this separate so a retained binding needn't keep the matcher alive.
export interface CursorColumns {
  readonly first: string;
  order: { names: string[]; positions: Record<string, number> } | undefined;
}

// Both consumers use the same validation and chunk handling. Only verified
// compact fields can be converted before the consumer requests their row.
interface CompactDecoder<T, Row> {
  term(type: TermType, value: string, annotation?: LiteralAnnotation): T;
  row(terms: Record<string, T>, size: number, columns?: CursorColumns): Row;
}

// Field names and metadata must be unescaped. In lexical values, consume
// each backslash with the following character so escaped quotes can't end
// the string. JSON.parse validates and decodes the escapes themselves.
const STRING_RUN = /[^"\\\x00-\x1f]*/.source;
const COMPACT_STRING = `"(${STRING_RUN})"`;
const ESCAPABLE_VALUE = String.raw`"(${STRING_RUN}(?:\\.${STRING_RUN})*)"`;
// The same suffix grammar captures datatype, language and direction in
// both the initial field match and any column whose annotation varies.
const LANGTAG_SOURCE = /[a-zA-Z]+(?:-[a-zA-Z0-9]+)*/.source;
const COMPACT_SUFFIX = String.raw`(?:,"datatype":${COMPACT_STRING}|,"xml:lang":"(${LANGTAG_SOURCE})"(?:,"its:dir":"(ltr|rtl)")?)?\}`;
// Capture the prefix, name, kind, lexical value and suffix before its three parts.
const COMPACT_FIELD = new RegExp(
  String.raw`(${COMPACT_STRING}:\{"type":"(uri|bnode|literal)","value":)${ESCAPABLE_VALUE}(${COMPACT_SUFFIX})`, 'y',
);

function annotationAt(match: RegExpExecArray, start: number): LiteralAnnotation | undefined {
  const language = match[start + 1];
  if (language === undefined) return match[start];
  return { language, direction: match[start + 2] as SparqlJsonTerm['its:dir'] };
}

interface CompactField {
  name: string;
  // Null means captured per row. A fixed plain literal has undefined annotation.
  type: TermType | null;
  annotation: LiteralAnnotation | undefined | null;
  pattern: RegExp;
  captures: number;
  // A kind mismatch requires a preceding row, so zero is a safe sentinel.
  lastKindChange: number;
}

// A short tail or mismatch leaves the parser at the start of the row.
function rowPattern(layout: CompactField[], count: number) {
  const fields = layout.map(col => col.pattern.source).join(',');
  const pattern = new RegExp(Array(count).fill(fields).join('\\},\\{') + '(?=\\})', 'y');
  const columns: CursorColumns = { first: layout[0]!.name, order: undefined };
  return { pattern, layout, columns };
}

type RowPattern = ReturnType<typeof rowPattern>;

function capturedTerm<T, Row>(
  field: CompactField, match: RegExpExecArray, start: number, decode: CompactDecoder<T, Row>,
): T {
  if (field.type === null) {
    // The node branch captures kind and value. The literal branch follows
    // with its own value and the three annotation captures.
    const kind = match[start] as 'uri' | 'bnode' | undefined;
    return kind === undefined
      ? decode.term('literal', match[start + 2]!, annotationAt(match, start + 3))
      : decode.term(kind, match[start + 1]!);
  }
  const annotation = field.annotation === null ? annotationAt(match, start + 1) : field.annotation;
  return decode.term(field.type, match[start]!, annotation);
}

// Keep the loop over verified captures separate from layout discovery.
// The first row can reuse the object prepared for the field parser.
function appendMatchedRows<T, Row>(
  values: RegExpExecArray, { layout, columns }: RowPattern, decode: CompactDecoder<T, Row>,
  rows: (Row | JsonRow)[], row: Record<string, T>,
): void {
  let capture = 1;
  while (capture < values.length) {
    const terms: Record<string, T> = capture === 1 ? row : {};
    for (let j = 0; j < layout.length; j++) {
      const column = layout[j]!;
      terms[column.name] = capturedTerm(column, values, capture, decode);
      capture += column.captures;
    }
    rows.push(decode.row(terms, layout.length, columns));
  }
}

/**
 * Read a prefix of complete rows in the serializer's compact layout. Each
 * field must match in full at the current position. Unsupported layouts
 * go through JSON.parse from the start of that row.
 */
function parseRowBatch<T, Row>(
  buf: string, start: number, end: number, decoder: CompactDecoder<T, Row>,
): (Row | JsonRow)[] | undefined {
  // Captures can retain their input buffer. Use JSON.parse for oversized batches.
  const compact = buf.length <= 128 * 1024;
  const escaped = compact && buf.includes('\\');
  const valuePattern = escaped ? ESCAPABLE_VALUE : COMPACT_STRING;
  const decode: CompactDecoder<T, Row> = escaped ? {
    term(type, value, annotation) {
      if (value.includes('\\')) value = JSON.parse(`"${value}"`) as string;
      return decoder.term(type, value, annotation);
    },
    row: decoder.row,
  } : decoder;
  const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  // Bound both individual patterns and the number of grouped captures.
  const maxLayout = 1024;
  const groupSize = 4;
  let layout: CompactField[] = [];
  let discoveringLayout = true;
  let repeated: RowPattern | undefined;
  let previousSize = 0;
  let widthChanges = 0;
  let rowsPerMatch = groupSize;
  let alternate: RowPattern | undefined;
  const rows: (Row | JsonRow)[] = [];
  batch: while (compact && buf[start] === '{') {
    const row: Record<string, T> = {};
    let i = start + 1;
    let matching = true;
    let size = 0;
    // An all-unbound solution still contributes one row. Keep the layout
    // of the surrounding rows and validate its delimiter as usual.
    const empty = buf[i] === '}';
    let group = repeated;
    if (group) group.pattern.lastIndex = i;
    let values = empty ? undefined : group?.pattern.exec(buf);
    if (!values && alternate && !empty) {
      alternate.pattern.lastIndex = i;
      values = alternate.pattern.exec(buf);
      group = alternate;
    }
    if (values) {
      i += values[0].length;
    } else if (!empty) for (;;) {
      const known = matching && size < layout.length ? layout[size] : undefined;
      if (known) known.pattern.lastIndex = i;
      const captured = known?.pattern.exec(buf);
      if (known && captured) {
        row[known.name] = capturedTerm(known, captured, 1, decode);
        i = known.pattern.lastIndex;
      } else {
        COMPACT_FIELD.lastIndex = i;
        const match = COMPACT_FIELD.exec(buf);
        // Leave duplicates and inherited names (including __proto__) to JSON.parse.
        if (!match || match[2]! in row) break batch;
        i = COMPACT_FIELD.lastIndex;
        const name = match[2]!;
        const type = match[3] as TermType;
        const annotation = annotationAt(match, 6);
        if (typeof annotation === 'object' && type !== 'literal') break batch;
        row[name] = decode.term(type, match[4]!, annotation);
        // Widen only the changed column. Rebuild the group because the
        // capture positions of later columns and rows have moved.
        const sameColumn = known && known.name === name;
        const varying = sameColumn && known.type === type && type === 'literal';
        const changed = sameColumn && known.type !== null && known.type !== type;
        if (changed && known.lastKindChange !== 0 && rows.length - known.lastKindChange <= groupSize) {
          // Keep annotations exclusive to literals, even in a mixed column.
          const node = String.raw`"(uri|bnode)","value":${valuePattern}\}`;
          const literal = `"literal","value":${valuePattern}${COMPACT_SUFFIX}`;
          const pattern = new RegExp(String.raw`"${escape(name)}":\{"type":(?:${node}|${literal})`, 'y');
          layout[size] = { name, type: null, annotation: null, pattern, captures: 6, lastKindChange: 0 };
          repeated = undefined;
        } else if (varying || (discoveringLayout && i - start <= maxLayout)) {
          const suffix = varying ? COMPACT_SUFFIX : escape(match[5]!);
          const pattern = new RegExp(escape(match[1]!) + valuePattern + suffix, 'y');
          layout[size] = {
            name, type, annotation: varying ? null : annotation, pattern, captures: varying ? 4 : 1, lastKindChange: 0,
          };
          repeated = undefined;
        } else {
          // An isolated exception costs less than capturing the kind for
          // every following row. Widen on a second miss within a group.
          if (changed) known.lastKindChange = rows.length;
          // Only a matching prefix inherits the first row's duplicate-name check.
          matching = false;
        }
      }
      size++;
      if (buf[i] !== ',') break;
      i++;
    }
    // Validate the final delimiter before emitting any part of a match.
    if (buf[i++] !== '}') break;
    if (i !== end && buf[i] !== ',') break;
    if (values && group) {
      appendMatchedRows(values, group, decode, rows, row);
    } else {
      rows.push(decode.row(row, size));
    }
    if (i === end) return rows;

    // Group matches and empty rows end a run of individual field checks.
    if (!size) widthChanges = 0;
    else if (previousSize && previousSize !== size) widthChanges++;
    const canGroup = size > 0 && i - start <= maxLayout && end - i >= 4096;
    const interleaved = rowsPerMatch > 1 && widthChanges >= groupSize;
    if (canGroup && repeated && size !== layout.length && (interleaved || (!alternate && size === previousSize))) {
      // Keep a verified projection and learn the other. If widths keep
      // changing without a group hit, match one complete row at a time
      // for the rest of this batch, still using only two layouts.
      if (interleaved) {
        rowsPerMatch = 1;
        repeated = rowPattern(layout, rowsPerMatch);
      }
      alternate = repeated;
      layout = [];
      discoveringLayout = true;
      repeated = undefined;
    } else if (!repeated && size > 0) {
      // Combine checks only after two nonempty rows agree on the whole layout.
      if (discoveringLayout) {
        discoveringLayout = false;
        if (size !== layout.length) layout.length = 0;
      } else if (canGroup && matching && size === layout.length) {
        repeated = rowPattern(layout, rowsPerMatch);
      }
    }
    previousSize = size;
    start = i + 1;
  }

  const rest = JSON.parse(`[${buf.slice(start, end)}]`) as JsonRow[];
  if (!rest.every((row) => row !== null && typeof row === 'object' && !Array.isArray(row))) return undefined;
  return rows.length ? rows.concat(rest) : rest;
}

/**
 * Incremental parser for a *chunked* SPARQL 1.1 JSON results document (the
 * engine's chunk sequence concatenates to one valid document): feed chunks
 * with `push()`, get back the solution rows completed by each chunk. Holds at
 * most one chunk plus a partial row in memory — never the whole document.
 * Parse whole-row chunks in one batch. For arbitrary splits a string-aware
 * scanner emits the completed rows and keeps the unfinished one.
 */
export class SparqlJsonRowsParser {
  #parser = new RowParser<SparqlJsonTerm, JsonRow>({
    term(type, value, annotation) {
      const term: SparqlJsonTerm = { type, value };
      if (typeof annotation === 'string') term.datatype = annotation;
      else if (annotation) {
        term['xml:lang'] = annotation.language;
        if (annotation.direction !== undefined) term['its:dir'] = annotation.direction;
      }
      return term;
    },
    row: terms => terms,
  });

  /** Set when the document is the ASK boolean form (it then has no rows). */
  boolean: boolean | undefined;

  /** Feeds the next chunk; returns the rows it completed. */
  push(chunk: string): Record<string, SparqlJsonTerm>[] {
    const result = this.#parser.push(chunk);
    if (typeof result !== 'boolean') return result;
    this.boolean = result;
    return [];
  }
}

// An IRI needs only its lexical string until a binding exposes the term.
export type CursorTerm = RDF.Term | string;

function cursorTerm(type: TermType, value: string, annotation?: LiteralAnnotation): CursorTerm {
  if (type === 'uri') return value;
  return typeof annotation === 'object' ? new Literal(value, annotation) : rdfTerm(type, value, annotation);
}

// Internal cursor adapter. Keep the general JSON suffix unconverted so
// unsupported terms still fail only when the consumer reaches that row.
export function rdfRowsParser<Row>(row: CompactDecoder<CursorTerm, Row>['row']) {
  return new RowParser({ term: cursorTerm, row });
}

class RowParser<T, Row> {
  #buf = '';
  #inBindings = false;
  #done = false;

  constructor(private readonly decode: CompactDecoder<T, Row>) {}

  push(chunk: string): (Row | JsonRow)[] | boolean {
    if (this.#done) return [];
    this.#buf += chunk;
    if (!this.#inBindings) {
      const start = this.#buf.indexOf('"bindings":[');
      if (start < 0) {
        // The ASK boolean form has no bindings array at all.
        const bool = /"boolean"\s*:\s*(true|false)/.exec(this.#buf);
        if (bool) {
          this.#done = true;
          this.#buf = '';
          return bool[1] === 'true';
        }
        return []; // head not complete yet — keep buffering
      }
      this.#buf = this.#buf.slice(start + '"bindings":['.length);
      this.#inBindings = true;
    }
    // queryChunks flushes after a row, with the comma on the next chunk.
    // A brace alone cannot prove alignment (it may close a term or be text).
    // Only consume the buffer if the entire candidate parses as row objects.
    const buf = this.#buf;
    const start = buf[0] === ',' ? 1 : 0;
    const final = buf.endsWith(']}}');
    const end = final ? buf.length - 3 : buf.length;
    if (buf[start] === '{' && buf[end - 1] === '}') {
      try {
        const rows = parseRowBatch(buf, start, end, this.decode);
        if (rows) {
          this.#buf = '';
          this.#done = final;
          return rows;
        }
      } catch (error) {
        if (!(error instanceof SyntaxError)) throw error;
        // A partial last row and malformed JSON are distinguished by the scanner.
      }
    }
    return this.#scanRows();
  }

  /** Extracts the complete top-level `{…}` row objects currently buffered. */
  #scanRows(): Record<string, SparqlJsonTerm>[] {
    const rows: Record<string, SparqlJsonTerm>[] = [];
    const buf = this.#buf;
    let i = 0;
    while (i < buf.length) {
      const c = buf[i]!;
      if (c === ',' || c === ' ' || c === '\n' || c === '\t' || c === '\r') {
        i++;
      } else if (c === ']') {
        this.#done = true; // end of the bindings array; trailing "}}"' ignored
        this.#buf = '';
        return rows;
      } else if (c === '{') {
        // Scan to the matching close brace, JSON-string-aware.
        let depth = 0;
        let inString = false;
        let j = i;
        for (; j < buf.length; j++) {
          const ch = buf[j]!;
          if (inString) {
            if (ch === '\\') j++;
            else if (ch === '"') inString = false;
          } else if (ch === '"') inString = true;
          else if (ch === '{') depth++;
          else if (ch === '}' && --depth === 0) break;
        }
        if (j >= buf.length) break; // row incomplete — wait for the next chunk
        rows.push(JSON.parse(buf.slice(i, j + 1)) as Record<string, SparqlJsonTerm>);
        i = j + 1;
      } else {
        throw new Error(`malformed SPARQL JSON results: unexpected ${JSON.stringify(c)} in bindings array`);
      }
    }
    this.#buf = buf.slice(i);
    return rows;
  }
}

// --- RDF/JS terms → N-Triples / SPARQL syntax ---------------------------------------------------

/**
 * Escapes a literal lexical form for the inside of a `"…"` N-Triples /
 * SPARQL `STRING_LITERAL_QUOTE`. Escapes `\`, `"`, and the whole C0 control
 * range plus DEL — the SPARQL grammar forbids a raw `#x22`/`#x5C`/`#xA`/`#xD`
 * inside a single-quoted string, and a raw control byte (e.g. TAB or NUL) is
 * exactly what an attacker would use to slip past a naive `"`-only escaper.
 * `\n`/`\r`/`\t`/`\b`/`\f` use their short forms; every other control char
 * becomes a `\uXXXX` escape.
 *
 * This is the SPARQL-injection guard for literal *values*: the output cannot
 * close its own quote or emit a raw newline, so a hostile value (e.g. an
 * ACL-derived label) stays confined to the literal token when the result is
 * re-parsed by sparq's own SPARQL lexer.
 */
function escapeLiteral(value: string): string {
  // " \  and C0 controls (#x00–#x1F) + DEL (#x7F).
  // eslint-disable-next-line no-control-regex
  return value.replace(/["\\\x00-\x1f\x7f]/g, (c) => {
    switch (c) {
      case '\\':
        return '\\\\';
      case '"':
        return '\\"';
      case '\n':
        return '\\n';
      case '\r':
        return '\\r';
      case '\t':
        return '\\t';
      case '\b':
        return '\\b';
      case '\f':
        return '\\f';
      default:
        return `\\u${c.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0')}`;
    }
  });
}

/**
 * Percent-encodes the characters the SPARQL/Turtle `IRIREF` production forbids
 * inside `<…>` — `< > " { } | ^` `` ` `` `\` and every codepoint in `#x00–#x20`
 * (controls and space). Without this a hostile IRI value — most importantly one
 * carrying a `>`, e.g. an ACL pointer IRI taken from untrusted input — could
 * close its own `<…>` bracket and inject arbitrary SPARQL.
 *
 * This is the SPARQL-injection guard for IRI *values*; it matches the illegal
 * set QLever's lexer rejects, so a value that round-trips here parses to the
 * same single IRI term in sparq's parser. Percent-encoding is IRI-preserving:
 * an endpoint dereferences the encoded form to the same resource.
 */
function escapeIri(value: string): string {
  // IRIREF illegal set: < > " { } | ^ ` \ and #x00–#x20 (controls + space).
  // eslint-disable-next-line no-control-regex
  return value.replace(/[<>"{}|^`\\\x00-\x20]/g, (c) => {
    const code = c.charCodeAt(0);
    return `%${code.toString(16).toUpperCase().padStart(2, '0')}`;
  });
}

const XSD_STRING = 'http://www.w3.org/2001/XMLSchema#string';

// Term parts with no escape form are validated, never rewritten: a crafted blank-node label,
// language tag or direction would otherwise end its token and inject statements (N-Quads) or
// query text (SPARQL). The rules are the N-Triples BLANK_NODE_LABEL and LANGTAG productions
// plus the RDF 1.2 `ltr`/`rtl` direction. A lone UTF-16 surrogate has no UTF-8 or UCHAR form,
// so it is rejected in IRIs and literals.
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
const PN_CHARS_BASE =
  'A-Za-z\\u00C0-\\u00D6\\u00D8-\\u00F6\\u00F8-\\u02FF\\u0370-\\u037D\\u037F-\\u1FFF'
  + '\\u200C-\\u200D\\u2070-\\u218F\\u2C00-\\u2FEF\\u3001-\\uD7FF\\uF900-\\uFDCF\\uFDF0-\\uFFFD'
  + '\\u{10000}-\\u{EFFFF}';
const PN_CHARS = `${PN_CHARS_BASE}_:\\-0-9\\u00B7\\u0300-\\u036F\\u203F-\\u2040`;
const BLANK_NODE_LABEL = new RegExp(`^[${PN_CHARS_BASE}_:0-9](?:[${PN_CHARS}.]*[${PN_CHARS}])?$`, 'u');
const LANGTAG = new RegExp(`^${LANGTAG_SOURCE}$`);

function noLoneSurrogate(value: string, what: string): string {
  if (LONE_SURROGATE.test(value)) {
    throw new Error(`cannot serialise ${what} ${JSON.stringify(value)}: it contains a lone surrogate`);
  }
  return value;
}

/**
 * Serialises a term to its N-Triples (and SPARQL constant) form. IRIs are percent-encoded
 * (see {@link escapeIri}) and literal values escaped; a blank-node label that is not a
 * `BLANK_NODE_LABEL`, a language tag that is not a `LANGTAG`, a direction other than
 * `ltr`/`rtl`, or a lone surrogate throws an `Error` instead.
 */
export function termToNT(term: RDF.Term): string {
  switch (term.termType) {
    case 'NamedNode':
      return `<${escapeIri(noLoneSurrogate(term.value, 'IRI'))}>`;
    case 'BlankNode':
      if (!BLANK_NODE_LABEL.test(term.value)) {
        throw new Error(`cannot serialise blank node label ${JSON.stringify(term.value)}: not an N-Triples BLANK_NODE_LABEL`);
      }
      return `_:${term.value}`;
    case 'Literal': {
      const quoted = `"${escapeLiteral(noLoneSurrogate(term.value, 'literal'))}"`;
      if (term.language !== '') {
        if (!LANGTAG.test(term.language)) {
          throw new Error(`cannot serialise language tag ${JSON.stringify(term.language)}: not an N-Triples LANGTAG`);
        }
        let dir = '';
        if (term.direction != null && term.direction !== '') {
          if (term.direction !== 'ltr' && term.direction !== 'rtl') {
            throw new Error(`cannot serialise base direction ${JSON.stringify(term.direction)}: must be "ltr" or "rtl"`);
          }
          dir = `--${term.direction}`;
        }
        return `${quoted}@${term.language}${dir}`;
      }
      if (term.datatype.value !== XSD_STRING) {
        return `${quoted}^^<${escapeIri(noLoneSurrogate(term.datatype.value, 'datatype IRI'))}>`;
      }
      return quoted;
    }
    case 'DefaultGraph':
      return '';
    default:
      throw new Error(`cannot serialise term type ${term.termType} to N-Triples`);
  }
}

/**
 * Serialises quads to N-Quads (a superset of N-Triples; default-graph quads
 * produce plain N-Triples lines). The sparq engine folds named graphs into the
 * default graph on load.
 */
export function quadsToNQuads(quads: Iterable<RDF.Quad>): string {
  let out = '';
  for (const quad of quads) {
    if (quad.subject.termType === 'Quad' || quad.object.termType === 'Quad') {
      throw new Error('RDF 1.2 triple terms are not supported');
    }
    const graph = quad.graph.termType === 'DefaultGraph' ? '' : ` ${termToNT(quad.graph)}`;
    out += `${termToNT(quad.subject)} ${termToNT(quad.predicate)} ${termToNT(quad.object)}${graph} .\n`;
  }
  return out;
}

// --- N-Triples → RDF/JS quads -------------------------------------------------------------------

/**
 * Decodes the N-Triples / Turtle string-escape sequences the engine's
 * serialiser can emit inside an `IRIREF` or a quoted literal: the single-char
 * escapes (`\t \b \n \r \f \" \' \\`) and the numeric `\uXXXX` / `\UXXXXXXXX`
 * forms. `pos` points just past the opening delimiter; returns the decoded
 * value and the index of the closing `end` delimiter.
 */
function unescapeNT(input: string, pos: number, end: '"' | '>'): { value: string; next: number } {
  let out = '';
  let i = pos;
  const n = input.length;
  while (i < n) {
    const c = input[i]!;
    if (c === end) return { value: out, next: i };
    if (c === '\\') {
      const e = input[i + 1];
      switch (e) {
        case 't': out += '\t'; i += 2; break;
        case 'b': out += '\b'; i += 2; break;
        case 'n': out += '\n'; i += 2; break;
        case 'r': out += '\r'; i += 2; break;
        case 'f': out += '\f'; i += 2; break;
        case '"': out += '"'; i += 2; break;
        case "'": out += "'"; i += 2; break;
        case '\\': out += '\\'; i += 2; break;
        case 'u': {
          out += String.fromCodePoint(parseInt(input.slice(i + 2, i + 6), 16));
          i += 6;
          break;
        }
        case 'U': {
          out += String.fromCodePoint(parseInt(input.slice(i + 2, i + 10), 16));
          i += 10;
          break;
        }
        default:
          throw new Error(`invalid N-Triples escape \\${e ?? ''}`);
      }
    } else {
      out += c;
      i++;
    }
  }
  throw new Error(`unterminated N-Triples ${end === '"' ? 'literal' : 'IRI'}`);
}

/** Reads one N-Triples term (IRI / blank node / literal) starting at `pos`. */
function parseTerm(line: string, pos: number): { term: RDF.Term; next: number } {
  const c = line[pos];
  if (c === '<') {
    const { value, next } = unescapeNT(line, pos + 1, '>');
    return { term: new NamedNode(value), next: next + 1 };
  }
  if (c === '_' && line[pos + 1] === ':') {
    let i = pos + 2;
    // PN_CHARS-ish run: stop at whitespace or the line terminator dot.
    while (i < line.length && !/[\s]/.test(line[i]!)) i++;
    return { term: new BlankNode(line.slice(pos + 2, i)), next: i };
  }
  if (c === '"') {
    const { value, next } = unescapeNT(line, pos + 1, '"');
    let i = next + 1;
    if (line[i] === '@') {
      let j = i + 1;
      while (j < line.length && /[A-Za-z0-9-]/.test(line[j]!)) j++;
      const tag = line.slice(i + 1, j);
      // RDF 1.2 base-direction: `@lang--dir`.
      const dirMatch = /^(.*?)--(ltr|rtl)$/.exec(tag);
      if (dirMatch) {
        return { term: new Literal(value, { language: dirMatch[1]!, direction: dirMatch[2] as 'ltr' | 'rtl' }), next: j };
      }
      return { term: new Literal(value, tag), next: j };
    }
    if (line[i] === '^' && line[i + 1] === '^') {
      const dt = parseTerm(line, i + 2);
      return { term: new Literal(value, dt.term as RDF.NamedNode), next: dt.next };
    }
    return { term: new Literal(value), next: i };
  }
  throw new Error(`unexpected token ${JSON.stringify(c ?? '')} parsing N-Triples term`);
}

/**
 * Parses an N-Triples document (the exact form the engine's CONSTRUCT /
 * DESCRIBE serialiser emits — `<s> <p> <o> .`, one triple per line, absolute
 * IRIs, canonical literal escapes) into RDF/JS {@link Quad}s in the default
 * graph. Blank-node labels are preserved verbatim (the engine freshens
 * template bnodes per solution, so labels are already globally unique). Blank
 * lines are skipped; a malformed line throws.
 */
export function parseNTriples(nt: string): Quad[] {
  const quads: Quad[] = [];
  for (const raw of nt.split('\n')) {
    const line = raw.trim();
    if (line === '') continue;
    const s = parseTerm(line, 0);
    let i = s.next;
    while (line[i] === ' ' || line[i] === '\t') i++;
    const p = parseTerm(line, i);
    i = p.next;
    while (line[i] === ' ' || line[i] === '\t') i++;
    const o = parseTerm(line, i);
    quads.push(
      new Quad(
        s.term as RDF.Quad_Subject,
        p.term as RDF.Quad_Predicate,
        o.term as RDF.Quad_Object,
      ),
    );
  }
  return quads;
}

// --- query-form detection ------------------------------------------------------------------------

export type QueryForm = 'SELECT' | 'ASK' | 'CONSTRUCT' | 'DESCRIBE';
const FORMS = new Set(['SELECT', 'ASK', 'CONSTRUCT', 'DESCRIBE']);

/**
 * Finds the query form keyword (the first bare SELECT/ASK/CONSTRUCT/DESCRIBE
 * token after the PREFIX/BASE prologue), skipping comments, IRIs and string
 * literals so e.g. `PREFIX ask: <http://ex/ASK#>` cannot confuse it.
 * Returns the form and its character offset, or `undefined` if none is found.
 */
export function detectQueryForm(sparql: string): { form: QueryForm; index: number; length: number } | undefined {
  let i = 0;
  const n = sparql.length;
  while (i < n) {
    const c = sparql[i]!;
    if (c === '#') {
      while (i < n && sparql[i] !== '\n') i++;
    } else if (c === '<') {
      while (i < n && sparql[i] !== '>') i++;
      i++;
    } else if (c === '"' || c === "'") {
      const quote = c;
      const long = sparql.startsWith(quote.repeat(3), i);
      const end = long ? quote.repeat(3) : quote;
      i += end.length;
      while (i < n) {
        if (sparql[i] === '\\') i += 2;
        else if (sparql.startsWith(end, i)) {
          i += end.length;
          break;
        } else i++;
      }
    } else if (/[A-Za-z]/.test(c)) {
      let j = i;
      while (j < n && /[A-Za-z]/.test(sparql[j]!)) j++;
      const word = sparql.slice(i, j).toUpperCase();
      // Not a keyword if part of a prefixed name (`ask:x`, `ex:ASK`) or a
      // variable (`?ask`): inspect the adjacent characters.
      const before = i > 0 ? sparql[i - 1]! : ' ';
      const after = j < n ? sparql[j]! : ' ';
      const isBareToken = !/[:?$@\w.-]/.test(before) && !/[:\w-]/.test(after);
      if (isBareToken && FORMS.has(word)) return { form: word as QueryForm, index: i, length: j - i };
      i = j;
    } else {
      i++;
    }
  }
  return undefined;
}

export { DataFactory };
