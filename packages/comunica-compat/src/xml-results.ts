/** Reading SPARQL results in XML, for endpoints that have no JSON. */
import type { SparqlJsonTerm } from '@sparq-org/sparq';
import type { JsonRow } from './rows.js';

interface Element {
  name: string;
  attributes: Record<string, string>;
  children: Element[];
  text: string;
}

const ENTITIES: Record<string, string> = { lt: '<', gt: '>', amp: '&', quot: '"', apos: '\'' };

function unescape(text: string): string {
  return text.replace(/&(?:#x([\da-f]+)|#(\d+)|(\w+));/gi, (entity, hex: string | undefined, decimal: string | undefined, name: string) => {
    if (hex) return String.fromCodePoint(Number.parseInt(hex, 16));
    if (decimal) return String.fromCodePoint(Number(decimal));
    return ENTITIES[name] ?? entity;
  });
}

/** Builds the tree of a document. Namespace prefixes of elements are dropped. */
function parseXml(document: string): Element {
  const root: Element = { name: '', attributes: {}, children: [], text: '' };
  const stack = [root];
  const token = /<!\[CDATA\[([\s\S]*?)\]\]>|<!--[\s\S]*?-->|<\?[\s\S]*?\?>|<!(?:[^<>[]|\[[\s\S]*?\])*>|<\/[^>]*>|<([^\s/>]+)((?:\s+[^\s=]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?)>|([^<]+)/g;
  for (const [all, cdata, tag, attributes, empty, text] of document.matchAll(token)) {
    const current = stack.at(-1)!;
    if (cdata !== undefined) current.text += cdata;
    else if (text !== undefined) current.text += unescape(text);
    else if (tag !== undefined) {
      const element: Element = { name: tag.slice(tag.indexOf(':') + 1), attributes: {}, children: [], text: '' };
      for (const [, name, double, single] of attributes!.matchAll(/([^\s=]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)) {
        element.attributes[name!] = unescape(double ?? single!);
      }
      current.children.push(element);
      if (!empty) stack.push(element);
    } else if (all.startsWith('</') && stack.length > 1) stack.pop();
  }
  if (stack.length > 1) throw new Error(`The XML document ends inside <${stack.at(-1)!.name}>`);
  return root;
}

const child = (element: Element, name: string): Element | undefined => element.children.find((other) => other.name === name);

function toTerm(element: Element): SparqlJsonTerm {
  const { name, text, attributes } = element;
  switch (name) {
    case 'uri':
    case 'bnode':
      return { type: name, value: text.trim() };
    case 'literal':
      return {
        type: 'literal',
        value: text,
        ...(attributes.datatype ? { datatype: attributes.datatype } : {}),
        ...(attributes['xml:lang'] ? { 'xml:lang': attributes['xml:lang'] } : {}),
        ...(attributes['its:dir'] ? { 'its:dir': attributes['its:dir'] } : {}),
      } as SparqlJsonTerm;
    case 'triple': {
      const part = (position: string): SparqlJsonTerm => toTerm(child(element, position)!.children[0]!);
      return { type: 'triple', value: { subject: part('subject'), predicate: part('predicate'), object: part('object') } } as unknown as SparqlJsonTerm;
    }
    default:
      throw new Error(`Unknown element <${name}> in SPARQL results`);
  }
}

export function parseXmlResults(document: string): { boolean?: boolean; rows: JsonRow[] } {
  const root = child(parseXml(document), 'sparql');
  if (!root) throw new Error('No <sparql> element in SPARQL results');
  const boolean = child(root, 'boolean');
  if (boolean) return { boolean: boolean.text.trim() === 'true', rows: [] };
  return {
    rows: (child(root, 'results')?.children ?? []).map((result) =>
      Object.fromEntries(result.children.map((binding) => [binding.attributes.name!, toTerm(binding.children[0]!)]))),
  };
}
