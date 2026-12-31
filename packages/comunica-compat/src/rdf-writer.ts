/** Writing quads as RDF documents. */
import type * as RDF from '@rdfjs/types';

const FORMATS = 'http://www.w3.org/ns/formats/';
const WRITABLE: Record<string, { priority: number; format: string }> = {
  'application/ld+json': { priority: 0.9, format: `${FORMATS}JSON-LD` },
  'application/n-quads': { priority: 1, format: `${FORMATS}N-Quads` },
  'application/n-triples': { priority: 0.8, format: `${FORMATS}N-Triples` },
  'application/trig': { priority: 0.95, format: `${FORMATS}TriG` },
  'text/n3': { priority: 0.35, format: `${FORMATS}N3` },
  'text/turtle': { priority: 0.6, format: `${FORMATS}Turtle` },
};
/** What the optional package `shaclc-write` adds. */
const SHACLC: typeof WRITABLE = {
  'text/shaclc': { priority: 0.1, format: `${FORMATS}Shaclc` },
  'text/shaclc-ext': { priority: 0.05, format: `${FORMATS}ShaclcExtended` },
};

let shaclcWriter: Promise<typeof import('shaclc-write') | undefined> | undefined;

function loadShaclcWriter(): NonNullable<typeof shaclcWriter> {
  shaclcWriter ??= import('shaclc-write').catch(() => undefined);
  return shaclcWriter;
}

export async function writableMediaTypes(): Promise<typeof WRITABLE> {
  return await loadShaclcWriter() ? { ...WRITABLE, ...SHACLC } : WRITABLE;
}

/** Writes quads, one piece of text for each batch. */
export async function* writeRdf(
  batches: AsyncIterable<RDF.Quad[]>,
  mediaType: string,
  prefixes: Record<string, string> = {},
): AsyncGenerator<string> {
  switch (mediaType) {
    case 'application/n-quads':
    case 'application/n-triples':
      for await (const batch of batches) yield batch.map(writeLine).join('');
      return;
    case 'text/turtle':
    case 'text/n3':
    case 'application/trig':
      yield* new TurtleWriter(prefixes).write(batches);
      return;
    case 'application/ld+json':
      yield* writeJsonLd(batches);
      return;
    default: {
      const writer = mediaType in SHACLC ? await loadShaclcWriter() : undefined;
      if (!writer) throw new Error(`RDF serialization failed: none of the configured actors can handle media type ${mediaType}`);
      const quads: RDF.Quad[] = [];
      for await (const batch of batches) quads.push(...batch);
      const { text } = await writer.write(quads, { errorOnUnused: true, extendedSyntax: mediaType === 'text/shaclc-ext', prefixes });
      yield text!;
    }
  }
}

// --- N-Triples, N-Quads, Turtle and TriG ---------------------------------------------------------

const XSD = 'http://www.w3.org/2001/XMLSchema#';
const RDF_TYPE = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#type';
const ESCAPES: Record<string, string> = { '"': '\\"', '\\': '\\\\', '\n': '\\n', '\r': '\\r', '\t': '\\t', '\b': '\\b', '\f': '\\f' };
const NUMBERS: Record<string, RegExp> = {
  [`${XSD}boolean`]: /^(?:true|false)$/,
  [`${XSD}integer`]: /^[+-]?\d+$/,
  [`${XSD}decimal`]: /^[+-]?\d*\.\d+$/,
  [`${XSD}double`]: /^[+-]?(?:\d+\.\d*|\.?\d+)[eE][+-]?\d+$/,
};

function unicodeEscape(character: string): string {
  const code = character.codePointAt(0)!;
  return code > 0xFFFF ? `\\U${code.toString(16).toUpperCase().padStart(8, '0')}` : `\\u${code.toString(16).toUpperCase().padStart(4, '0')}`;
}

function writeString(value: string): string {
  // Turtle can't write half of a surrogate pair at all, so it becomes the replacement character.
  return `"${value.replace(/["\\\u0000-\u001F\u007F\uD800-\uDFFF\uFFFE\uFFFF]/gu, (character) =>
    ESCAPES[character] ?? (/[\uD800-\uDFFF]/.test(character) ? '\uFFFD' : unicodeEscape(character)))}"`;
}

function writeFullIri(iri: string): string {
  return `<${iri.replace(/[\u0000-\u0020<>"{}|^`\\]/g, unicodeEscape)}>`;
}

function writeWith(term: RDF.Term, iri: (value: string) => string, short: boolean): string {
  switch (term.termType) {
    case 'NamedNode':
      return iri(term.value);
    case 'BlankNode':
      // Labels of RDF/JS terms can hold characters that labels in a document can not.
      return `_:${term.value.replace(/^-|[^\w-]/gu, (character) => `_${character.codePointAt(0)!.toString(16)}_`) || '_'}`;
    case 'Variable':
      return `?${term.value}`;
    case 'Literal': {
      const { value, language, direction, datatype } = term;
      if (language) return `${writeString(value)}@${language}${direction ? `--${direction}` : ''}`;
      if (datatype.value === `${XSD}string`) return writeString(value);
      if (short && NUMBERS[datatype.value]?.test(value)) return value;
      return `${writeString(value)}^^${iri(datatype.value)}`;
    }
    case 'Quad':
      return `<<( ${[term.subject, term.predicate, term.object].map((part) => writeWith(part, iri, short)).join(' ')} )>>`;
    default:
      return '';
  }
}

function writeLine({ subject, predicate, object, graph }: RDF.Quad): string {
  const terms = graph.termType === 'DefaultGraph' ? [subject, predicate, object] : [subject, predicate, object, graph];
  return `${terms.map((term) => writeWith(term, writeFullIri, false)).join(' ')} .\n`;
}

/** Writes Turtle and TriG. A subject or predicate that repeats right after itself is left out. */
class TurtleWriter {
  readonly #prefixes: [prefix: string, iri: string][];

  constructor(prefixes: Record<string, string>) {
    this.#prefixes = Object.entries(prefixes).sort(([, a], [, b]) => b.length - a.length);
  }

  readonly #iri = (iri: string): string => {
    for (const [prefix, start] of this.#prefixes) {
      if (!iri.startsWith(start)) continue;
      const local = iri.slice(start.length);
      if (/^(?:[A-Za-z0-9_](?:[\w-]*[\w])?)?$/.test(local)) return `${prefix}:${local}`;
    }
    return writeFullIri(iri);
  };

  async *write(batches: AsyncIterable<RDF.Quad[]>): AsyncGenerator<string> {
    if (this.#prefixes.length > 0) {
      yield `${this.#prefixes.map(([prefix, iri]) => `@prefix ${prefix}: ${writeFullIri(iri)}.\n`).join('')}\n`;
    }
    const term = (value: RDF.Term): string => writeWith(value, this.#iri, true);
    let last: RDF.Quad | undefined;
    const end = (): string => (!last ? '' : last.graph.termType === 'DefaultGraph' ? '.\n' : '\n}\n');
    for await (const batch of batches) {
      let text = '';
      for (const quad of batch) {
        const { subject, predicate, object, graph } = quad;
        const verb = predicate.value === RDF_TYPE ? 'a' : term(predicate);
        const sameGraph = last !== undefined && last.graph.equals(graph);
        if (sameGraph && last!.subject.equals(subject)) {
          text += last!.predicate.equals(predicate) ? `, ${term(object)}` : `;\n    ${verb} ${term(object)}`;
        } else {
          if (sameGraph) text += '.\n';
          else text += end() + (graph.termType === 'DefaultGraph' ? '' : `${term(graph)} {\n`);
          text += `${term(subject)} ${verb} ${term(object)}`;
        }
        last = quad;
      }
      yield text;
    }
    yield end();
  }
}

// --- JSON-LD -------------------------------------------------------------------------------------

type Node = Record<string, unknown>;

/** Writes expanded JSON-LD, one object for each run of quads with the same graph and subject. */
async function* writeJsonLd(batches: AsyncIterable<RDF.Quad[]>): AsyncGenerator<string> {
  let separator = '[\n';
  let graph: { term: RDF.Term; node: Node; subjects: Node[] } | undefined;
  let subject: { term: RDF.Term; node: Node } | undefined;
  const flush = function* (): Generator<string> {
    const node = graph?.node ?? subject?.node;
    if (node) {
      yield separator + JSON.stringify(node, null, '  ').replace(/^/gm, '  ');
      separator = ',\n';
    }
    graph = undefined;
    subject = undefined;
  };
  for await (const batch of batches) {
    for (const quad of batch) {
      const inGraph = quad.graph.termType !== 'DefaultGraph';
      if (graph ? !graph.term.equals(quad.graph) : inGraph || (subject && !subject.term.equals(quad.subject))) yield* flush();
      if (inGraph && !graph) {
        const subjects: Node[] = [];
        graph = { term: quad.graph, node: { '@id': jsonLdId(quad.graph), '@graph': subjects }, subjects };
      }
      if (!subject?.term.equals(quad.subject)) {
        subject = { term: quad.subject, node: { '@id': jsonLdId(quad.subject) } };
        graph?.subjects.push(subject.node);
      }
      const { predicate, object } = quad;
      if (predicate.value === RDF_TYPE && object.termType !== 'Literal') {
        ((subject.node['@type'] ??= []) as unknown[]).push(jsonLdId(object));
      } else {
        ((subject.node[predicate.value] ??= []) as unknown[]).push(jsonLdValue(object));
      }
    }
  }
  yield* flush();
  yield separator === '[\n' ? '[]\n' : '\n]\n';
}

function jsonLdId(term: RDF.Term): unknown {
  if (term.termType === 'Quad') {
    throw new Error('JSON-LD can not hold triple terms. Use a format of RDF 1.2, such as application/n-quads.');
  }
  return term.termType === 'BlankNode' ? `_:${term.value}` : term.value;
}

function jsonLdValue(term: RDF.Term): unknown {
  if (term.termType !== 'Literal') return { '@id': jsonLdId(term) };
  const { value, language, direction, datatype } = term;
  if (language) return { '@value': value, '@language': language, ...(direction ? { '@direction': direction } : {}) };
  return datatype.value === `${XSD}string` ? { '@value': value } : { '@value': value, '@type': datatype.value };
}
