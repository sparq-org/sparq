// Random documents, stores and queries, the same ones for the same number.
import { createHash } from 'node:crypto'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
/** rdflib.js as it is published. */
export const theirs = require('rdflib')
export const ours = require('../lib/index.js')
export const engine = require('../lib/engine.js')

/** How often a test with random input repeats; `ROUNDS=20000 npm test` looks longer. */
export const rounds = usual => Number(process.env.ROUNDS) || usual

export class Random {
  constructor (seed) {
    this.state = seed * 2654435761 >>> 0
  }

  /** A whole number from 0 up to, but not including, `limit`. */
  below (limit) {
    this.state = this.state + 0x6D2B79F5 >>> 0
    let t = this.state
    t = Math.imul(t ^ t >>> 15, t | 1)
    t ^= t + Math.imul(t ^ t >>> 7, t | 61)
    return ((t ^ t >>> 14) >>> 0) % limit
  }

  chance (percent) {
    return this.below(100) < percent
  }

  of (list) {
    return list[this.below(list.length)]
  }
}

const IRIS = [
  ':a', ':b', ':c', ':d-e', 'ex:a', 'ex:b1', 'ex:', ':', '<#frag>', '<other>', '<../up>', '<>', '<?q=1>', '<//host/x>', '</root>',
  '<http://example.org/a>', '<http://example.org/x/y#z>', '<https://example.com/caf\u00e9>', '<mailto:me@example.org>', '<urn:x:1>'
]
const PREDICATES = ['a', ':p', ':q', 'ex:r', '<http://www.w3.org/2002/07/owl#label>', '<p>']
const LITERALS = [
  '"x"', '"x"@en', '"x"@de-AT', '"""long "quoted"\ntext"""', '"tab\\t nl\\n quote\\" back\\\\"', '"\\u00e9\\u20AC"', '""',
  '"\u{1F600}"', '5', '-7', '+3', '0', '1.5', '-0.25', 'true', 'false', '"5"^^xsd:integer', '"2020-01-01"^^xsd:date',
  '"z"^^ex:type', '"z"^^<http://example.org/type>', '"plain"^^xsd:string'
]

/** A Turtle document that rdflib.js can read. */
export function turtle (random) {
  const space = () => random.of([' ', ' ', ' ', '\n', '  ', '\t', ' # note\n', '\r\n'])
  const blank = () => '_:' + random.of(['x', 'y', 'z1', 'n0'])
  const object = depth => {
    const kind = random.below(100)
    if (kind < 40) return random.of(IRIS)
    if (kind < 70) return random.of(LITERALS)
    if (kind < 80 || depth > 2) return blank()
    if (kind < 85) return '[]'
    if (kind < 92) return '[' + space() + properties(depth + 1) + space() + ']'
    return '(' + space() + Array.from({ length: random.below(4) }, () => element(depth + 1) + space()).join('') + ')'
  }
  // rdflib.js reads a boolean in a list as two undefined values.
  const element = depth => {
    const text = object(depth)
    return text === 'true' || text === 'false' ? ':a' : text
  }
  const properties = depth => {
    const parts = Array.from({ length: 1 + random.below(3) }, () =>
      random.of(PREDICATES) + space() + Array.from({ length: 1 + random.below(3) }, () => object(depth)).join(space() + ',' + space()))
    return parts.join(space() + ';' + space()) + (random.chance(10) ? ' ;' : '')
  }
  let text = '@prefix ex: <http://example.org/ns#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n'
  if (random.chance(80)) text += '@prefix : <http://example.org/d/> .\n'
  for (let i = random.below(8); i >= 0; i--) {
    if (random.chance(5)) text += random.of(['@prefix ex: <http://example.net/> .\n', '@base <http://example.net/dir/> .\n', '@prefix q: <#> .\n'])
    const subject = random.below(100)
    if (subject < 65) text += random.of(IRIS)
    else if (subject < 80) text += blank()
    else if (subject < 92) text += '[' + space() + properties(1) + space() + ']'
    else text += '(' + element(2) + ')'
    text += space() + properties(0) + space() + '.' + space()
  }
  return text
}

/** The document with one small mistake or change in it. */
export function changed (random, text) {
  const at = random.below(text.length)
  switch (random.below(4)) {
    case 0:
      return text.slice(0, at) + text.slice(at + 1)
    case 1:
      return text.slice(0, at) + random.of(['.', ';', ',', '"', ' ', '[', ']', '(', ')', '<', '>', '\\', '\n', ':', 'a', '1', '@', '{', '}', '^', '=', '#', 'e', '%', '\u00e9']) + text.slice(at)
    case 2: {
      const end = at + random.below(12)
      return text.slice(0, end) + text.slice(at)
    }
    default:
      return text.slice(0, at) + text.slice(at + random.below(12))
  }
}

/** The terms and statements that random stores are made of, for one of the two libraries. */
export class Terms {
  constructor (library) {
    this.library = library
  }

  /** A term by its number, or by a list of numbers for a collection. */
  term (what) {
    const { library: $rdf } = this
    if (Array.isArray(what)) return new $rdf.Collection(what.map(x => this.term(x)))
    const [kind, ...rest] = what.split(' ')
    const value = rest.join(' ')
    switch (kind) {
      case 'iri': return $rdf.sym(value)
      case 'blank': return new $rdf.BlankNode(value)
      case 'text': return $rdf.lit(value)
      case 'en': return $rdf.lit(value, 'en')
      case 'var': return $rdf.variable(value)
      default: return $rdf.lit(value, '', $rdf.sym(XSD + kind))
    }
  }
}

const XSD = 'http://www.w3.org/2001/XMLSchema#'
const E = 'http://example.org/'
export const DOCUMENTS = ['iri ' + E + 'doc1', 'iri ' + E + 'doc2', 'iri ' + E + 'doc3']
export const SUBJECTS = ['a', 'b', 'c', 'deep/path#d', 'e.f', 'g.', '%41b', 'caf\u00e9', 'cafe\u0301', '\u{1F600}'].map(x => 'iri ' + E + x)
  .concat('blank x', 'blank y', 'blank z', 'iri http://other.example/ns#k', 'iri urn:x:1')
export const LINKS = ['iri ' + E + 'p', 'iri ' + E + 'q', 'iri http://www.w3.org/1999/02/22-rdf-syntax-ns#type',
  'iri http://xmlns.com/foaf/0.1/knows', 'iri http://unknown.example/words/r',
  'iri http://www.w3.org/2002/07/owl#sameAs', 'iri http://www.w3.org/2000/10/swap/log#implies']
export const VALUES = SUBJECTS.concat('text x', 'text ', 'en x', 'en y', 'integer 5', 'integer 07', 'decimal 1.5', 'decimal 2', 'double 1.5',
  'double 1e3', 'boolean 1', 'boolean 0', 'date 2020-01-01', 'text say "hi" \\ to\nall of the people here', 'text \u00e9\u{1F600}', 'text 5', 'text \\ud83d\\ude00 \\')

/** A statement as four descriptions of terms. */
export function statement (random, lists = true) {
  const list = (depth = 0) => Array.from({ length: random.below(4) }, () => depth < 2 && random.chance(8) ? list(depth + 1) : random.of(VALUES))
  return [
    random.of(SUBJECTS), random.of(LINKS),
    lists && random.chance(8) ? list() : random.of(VALUES),
    random.of(DOCUMENTS)
  ]
}

/** What a term says. Lists get other numbers in each library, so they are described by their elements. */
export function say (term) {
  if (term === undefined || term === null) return String(term)
  if (term.termType === 'Collection') return '(' + term.elements.map(say).join(' ') + ')' + (term.closed ? '' : ' open')
  if (term.termType === 'Literal') return JSON.stringify(term.value) + '@' + term.language + '^^' + term.datatype.value
  if (term.termType === 'Graph') return '{' + term.statements.map(sayStatement).join('\n') + '}'
  return term.termType + ' ' + term.value
}

export function sayStatement (st) {
  return [st.subject, st.predicate, st.object, st.graph].map(say).join('  ')
}

/**
 * All that can be seen of a store: the statements in order, and each index in order.
 *
 * rdflib.js names the blank node of `[]` after a line, which it counts more than once in places,
 * and a column, or after a number that goes up with each list. The names are numbered here in the
 * order in which they turn up.
 */
export function sayStore (kb) {
  const names = new Map()
  const say = st => sayStatement(st).replace(/BlankNode (_g_L\d+C\d+(?:_\d+)?|n\d+)/g, (_, name) => {
    if (!names.has(name)) names.set(name, 'BlankNode [' + names.size + ']')
    return names.get(name)
  })
  const statements = kb.statements.map(say)
  const index = kb.index.map(part => Object.values(part).map(list => list.map(say)))
  return { statements, index, namespaces: { ...kb.namespaces } }
}

/**
 * What a store says, in lines that are the same for two stores that differ only in the names of
 * blank nodes, in the form of lists and numbers, and in needless escapes in IRIs.
 */
export function meaning (kb) {
  const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#'
  const statements = []
  let lists = 0
  const read = term => {
    if (term.termType === 'NamedNode') return '<' + decodeURI(term.value)
    if (term.termType === 'BlankNode') return '_:' + term.value
    if (term.termType === 'Collection') {
      return term.elements.reduceRight((rest, element) => {
        const node = '_:list ' + lists++
        statements.push([node, '<' + RDF + 'first', read(element)], [node, '<' + RDF + 'rest', rest])
        return node
      }, '<' + RDF + 'nil')
    }
    const type = term.datatype.value
    const value = /#(integer|decimal|double)$/.test(type) ? String(Number(term.value)) : type.endsWith('#boolean') ? String(/^(1|true)$/.test(term.value)) : term.value
    return JSON.stringify(value) + '@' + term.language.toLowerCase() + '^^' + type
  }
  for (const { subject, predicate, object } of kb.statements) statements.push([read(subject), read(predicate), read(object)])
  // Each round, a blank node is described by the statements around it.
  let names = new Map()
  const name = (x, self) => x === self ? 'self' : x.startsWith('_:') ? names.get(x) || 'node' : x
  for (let round = 0; round < 6; round++) {
    const around = new Map()
    for (const [s, p, o] of statements) {
      for (const x of new Set([s, o])) {
        if (!x.startsWith('_:')) continue
        if (!around.has(x)) around.set(x, new Set())
        around.get(x).add([name(s, x), p, name(o, x)].join(' '))
      }
    }
    names = new Map([...around].map(([x, lines]) => [x, createHash('md5').update([...lines].sort().join('\n')).digest('hex')]))
  }
  return [...new Set(statements.map(([s, p, o]) => [name(s), p, name(o)].join(' ')))].sort()
}
