/**
 * The Notation3 parser of rdflib.js, which leaves strict Turtle to sparq.
 */
import createSinkParser, { SinkParser } from './n3parser-rdflib'
import { convertFirstRestNil } from './lists'
import { addTogether } from './store'
import { current } from './engine'

export default createSinkParser
export { SinkParser }

const XSD = 'http://www.w3.org/2001/XMLSchema#'
const NIL = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#nil'

// The kinds of terms, from crates/sparq-syntax-wasm/src/table.rs.
const IRI = 0
const BLANK = 1
const TAGGED = 3
const LIST = 4
const DOUBLE = 5

const loadBuf = SinkParser.prototype.loadBuf

SinkParser.prototype.loadBuf = function (buf) {
  const engine = isFresh(this) && typeof buf === 'string' ? current() : null
  // A character cut in half can't be handed over.
  if (engine && !/\p{Surrogate}/u.test(buf)) {
    let table
    try {
      table = engine.turtleForRdflib(buf, this._thisDoc)
    } catch {
      // Not strict Turtle. If it isn't Notation3 either, the parser below says where.
    }
    if (table) {
      try {
        // Without collections, a list is written out while the statements around it are read.
        if (table.lists.length === 0 || this._store.rdfFactory.supports['COLLECTIONS']) return load(this, buf, table)
      } finally {
        table.free()
      }
    }
  }
  return loadBuf.call(this, buf)
}

/** Whether nothing was set or read before that changes what a document means. */
function isFresh (parser) {
  const { _bindings, _formula, _genPrefix, _store, _thisDoc } = parser
  return !!_thisDoc && _formula === _store && parser._baseURI === _thisDoc && _genPrefix === _thisDoc + '#_g' &&
    parser.statementCount === 0 && !parser.keywordsSet && Object.keys(_bindings).length === 1 && !!_bindings['']
}

function load (parser, buf, table) {
  const store = parser._store
  const { rows, terms, hasNil, distinct } = readTable(parser, buf, table)
  if (!distinct || !addTogether(store, terms, rows, parser.source)) {
    for (let i = 0; i < rows.length; i += 3) {
      parser._formula.add(terms[rows[i]], terms[rows[i + 1]], terms[rows[i + 2]], parser.source)
    }
  }
  parser.statementCount = rows.length / 3
  if (hasNil && store.rdfFactory.supports['COLLECTIONS']) convertFirstRestNil(store, parser.source)
  return parser._formula
}

/** For each store, what its documents with a `[]` add to the names of these nodes. */
const suffixes = new WeakMap()

/**
 * What makes the nodes of this document differ from those of others.
 *
 * A `[]` is named after its place, which in rdflib.js makes it the same node as a `[]` at the same
 * place of another document. So each text after the first one gets a number. Reading a document
 * again gives the same nodes, as in rdflib.js.
 */
function suffixOf (store, document, text) {
  if (!suffixes.has(store)) suffixes.set(store, new Map())
  const known = suffixes.get(store)
  let hash = 0
  for (let i = 0; i < text.length; i++) hash = Math.imul(hash ^ text.charCodeAt(i), 16777619)
  const key = `${text.length} ${hash} ${document}`
  if (!known.has(key)) known.set(key, known.size === 0 ? '' : '_' + (known.size + 1))
  return known.get(key)
}

/** Make the terms of a table, and tell the store its prefixes. */
function readTable (parser, buf, table) {
  const store = parser._store
  const { ends, lists, prefixes, statements: rows, terms: words, texts } = table
  const text = at => texts.slice(at === 0 ? 0 : ends[at - 1], ends[at])

  for (let i = 0; i < prefixes.length; i += 2) {
    const name = text(prefixes[i])
    const iri = text(prefixes[i + 1])
    parser._bindings[name] = iri
    parser.bind(name, encodeURI(iri))
  }

  let hasNil = false
  let suffix
  // Two ways to write a double can give the same literal.
  let distinct = true
  const doubles = new Set()
  const double = value => {
    if (doubles.has(value)) distinct = false
    doubles.add(value)
    return value
  }
  const datatypes = new Map()
  const terms = new Array(words.length)
  const late = []
  for (let i = 0; i < words.length; i++) {
    const word = words[i]
    const value = text(i)
    switch (word & 7) {
      case IRI:
        if (value === NIL) hasNil = true
        terms[i] = store.sym(value)
        break
      case BLANK:
        if (value.startsWith('_g_L')) {
          suffix ??= suffixOf(store, parser._thisDoc, buf)
          terms[i] = store.bnode(value + suffix)
        } else {
          terms[i] = store.bnode(value)
        }
        break
      case TAGGED:
        terms[i] = store.literal(value, text(word >>> 3))
        break
      case LIST:
        late.push(i)
        break
      case DOUBLE:
        // Beyond the range of a double, JavaScript's own form is no longer a number.
        terms[i] = store.literal(double(isFinite(value) ? '' + parseFloat(value) : value), store.sym(XSD + 'double'))
        break
      default: {
        let datatype = datatypes.get(word)
        if (datatype === undefined) {
          const iri = text(word >>> 3)
          datatype = iri === XSD + 'string' ? null : store.sym(iri)
          datatypes.set(word, datatype)
        }
        if (datatype && datatype.value === XSD + 'double') double(value)
        terms[i] = store.literal(value, datatype)
      }
    }
  }
  // The offsets grow from inner lists to outer ones, and rdflib.js numbers them in that order.
  late.sort((a, b) => words[a] - words[b])
  for (const i of late) {
    const offset = words[i] >>> 3
    const members = Array.from(lists.subarray(offset + 1, offset + 1 + lists[offset]), at => terms[at])
    terms[i] = store.list(members, store)
  }
  return { rows, terms, hasNil, distinct }
}
