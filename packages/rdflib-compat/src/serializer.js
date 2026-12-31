/**
 * The writer of rdflib.js, which does each piece of work once.
 *
 * rdflib.js puts the text of both statements together for each comparison while it sorts them,
 * reads each subject back from that text, works out the short form of an IRI each time the IRI
 * occurs, and makes JSON-LD by reading its own Turtle again. The documents are the same,
 * character for character, but for four cases in which rdflib.js writes something else than
 * what is in the store:
 *
 * - Blank nodes that form a ring are written. rdflib.js leaves them out.
 * - Lists are written with their elements. rdflib.js only writes a blank node for a list that is a
 *   subject, and in N-Triples and RDF/XML it leaves out elements of others.
 * - The boolean literal `"true"` is written as `true`. rdflib.js only knows it as `"1"`.
 * - Numbers in JSON-LD keep digits that a JavaScript number can't hold.
 */
import createSerializer, { Serializer } from './serializer-rdflib'
import { heavyCompare } from './utils-js'

export { Serializer }
export default createSerializer

const proto = Serializer.prototype
const { atomicTermToN3, statementsToN3, statementsToXML, stringToN3, symbolToN3 } = proto

const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#'
const XSD = 'http://www.w3.org/2001/XMLSchema#'
/** The one IRI that `statementsToN3` sorts under another name. */
const TYPE = { [RDF + 'type']: 'aaa:00' }

/** The short forms of the IRIs in the document that is being written. */
const SHORT = Symbol('short')
/** The blank nodes that aren't written inside another node, however few statements mention them. */
const ALONE = Symbol('alone')

/** Call `write` with a memory for the short forms of IRIs, which depend on the settings. */
function remembering (serializer, write) {
  if (serializer[SHORT]) return write()
  serializer[SHORT] = new Map()
  try {
    return write()
  } finally {
    serializer[SHORT] = undefined
  }
}

proto.symbolToN3 = function (x) {
  const known = this[SHORT]
  if (!known) return symbolToN3.call(this, x)
  const uri = x.uri
  let short = known.get(uri)
  if (short === undefined) {
    short = symbolToN3.call(this, x)
    known.set(uri, short)
  }
  return short
}

proto.atomicTermToN3 = function (expr, stats) {
  if (expr.termType === 'Literal' && expr.value === 'true' && expr.datatype && expr.datatype.value === XSD + 'boolean' &&
      this.flags.indexOf('x') < 0) return 'true'
  return atomicTermToN3.call(this, expr, stats)
}

proto.stringToN3 = function (str, flags) {
  // eslint-disable-next-line no-control-regex
  if (!/[\\"\b\f\r\v\t\n\u0080-\uffff]/.test(str)) return '"' + str + '"'
  return stringToN3.call(this, str, flags)
}

proto.statementsToN3 = function (sts) {
  sortStatements(sts, this.store)
  // This sorts them again, which takes little time as they are in order.
  return remembering(this, () => statementsToN3.call(this, sts))
}

proto.statementsToXML = function (sts) {
  return remembering(this, () => {
    const { nodes, statements } = listsAsStatements(this.rdfFactory, sts)
    this[ALONE] = nodes
    try {
      return statementsToXML.call(this, statements)
    } finally {
      this[ALONE] = undefined
    }
  })
}

/**
 * The statements with `rdf:first` and `rdf:rest` for the lists that rdflib.js can't write whole in
 * RDF/XML: it has no form for a list as a subject, and leaves out each element that has no
 * statements of its own.
 */
function listsAsStatements (factory, sts) {
  const nodes = new Set()
  if (!sts.some(st => st.subject.termType === 'Collection' || st.object.termType === 'Collection')) return { nodes, statements: sts }
  const described = new Set(sts.map(st => st.subject.toNT()))
  const [first, rest, nil] = ['first', 'rest', 'nil'].map(name => factory.namedNode(RDF + name))
  const statements = []
  const heads = new Map()
  const head = (list, graph) => {
    let node = heads.get(list)
    if (!node) {
      node = nil
      for (let i = list.elements.length - 1; i >= 0; i--) {
        const element = list.elements[i]
        const next = factory.blankNode()
        nodes.add(String(next))
        statements.push(factory.quad(next, first, element.termType === 'Collection' ? head(element, graph) : element, graph))
        statements.push(factory.quad(next, rest, node, graph))
        node = next
      }
      heads.set(list, node)
    }
    return node
  }
  for (const st of sts) {
    const { subject, predicate, object, graph } = st
    const s = subject.termType === 'Collection' ? head(subject, graph) : subject
    const o = object.termType === 'Collection' && !object.elements.every(x => /Node$/.test(x.termType) && described.has(x.toNT()))
      ? head(object, graph)
      : object
    statements.push(s === subject && o === object ? st : factory.quad(s, predicate, o, graph))
  }
  return { nodes, statements }
}

proto.statementsToNTriples = function (sts) {
  return remembering(this, () => {
    const kb = this.store
    const quads = this.flags.indexOf('q') >= 0
    const texts = sts.map(String)
    const order = ascending(texts.length).sort((a, b) => texts[a] < texts[b] ? -1 : texts[a] > texts[b] ? 1 : a - b)
    let str = ''
    const term = x => {
      if (x.termType !== 'Collection') return this.atomicTermToN3(x)
      const list = x.elements
      let rest = kb.sym(RDF + 'nil')
      for (let i = list.length - 1; i >= 0; i--) {
        const bnode = this.rdfFactory.blankNode()
        const first = term(bnode) + ' ' + term(kb.sym(RDF + 'first')) + ' ' + term(list[i]) + '.\n'
        str += first
        str += term(bnode) + ' ' + term(kb.sym(RDF + 'rest')) + ' ' + term(rest) + '.\n'
        rest = bnode
      }
      return this.atomicTermToN3(rest)
    }
    for (const at of order) {
      const st = sts[at]
      let line = term(st.subject) + ' ' + term(st.predicate) + ' ' + term(st.object) + ' '
      if (quads) line += term(st.why) + ' '
      str += line + '.\n'
    }
    return str
  })
}

proto.rootSubjects = function (sts) {
  const incoming = {}
  const subjects = {}
  const first = new Map()
  const mention = (x, subject) => {
    if (x.termType !== 'BlankNode') return // which is all that is asked for
    const node = String(x)
    if (!Object.prototype.hasOwnProperty.call(incoming, node)) incoming[node] = []
    incoming[node].push(subject)
    if (this[ALONE] && this[ALONE].has(node)) incoming[node].push(subject)
  }
  let last
  let same
  for (let i = 0; i < sts.length; i++) {
    const { subject, predicate, object } = sts[i]
    for (const y of [subject, predicate, object]) {
      if (y.termType === 'Collection') y.elements.forEach(z => mention(z, subject))
    }
    mention(object, subject)
    if (subject !== last) {
      const text = this.toStr(subject)
      same = subjects[text]
      if (!same) {
        same = subjects[text] = []
        first.set(text, subject)
      }
      last = subject
    }
    same.push(sts[i])
  }

  const roots = []
  const rootsHash = {}
  const root = (text, y) => {
    roots.push(y)
    rootsHash[text] = true
  }
  const inside = []
  for (const [text, y] of first) {
    if (y.termType === 'BlankNode' && incoming[y] && incoming[y].length === 1) inside.push(text)
    else root(text, y)
  }
  if (inside.length) {
    // Each of these is written where it is mentioned. In a ring that would be nowhere.
    const reached = new Set()
    const reach = start => {
      const open = [start]
      while (open.length) {
        for (const { object } of subjects[open.pop()] || []) {
          for (const y of object.termType === 'Collection' ? object.elements : [object]) {
            const text = y.termType === 'BlankNode' ? y.toNT() : ''
            if (!text || rootsHash[text] || reached.has(text)) continue
            reached.add(text)
            open.push(text)
          }
        }
      }
    }
    roots.forEach(y => reach(this.toStr(y)))
    for (const text of inside) {
      if (reached.has(text)) continue
      root(text, first.get(text))
      reach(text)
    }
  }
  this.incoming = incoming
  return { roots, subjects, rootsHash, incoming }
}

proto.statementsToJsonld = function (sts) {
  return remembering(this, () => JSON.stringify(jsonld(this, sts), null, 2))
}

/** The document that ttl2jsonld makes of the Turtle of these statements. */
function jsonld (serializer, sts) {
  const { flags, prefixes } = serializer
  sortStatements(sts, serializer.store)
  if (serializer.base && !serializer.defaultNamespace) serializer.defaultNamespace = serializer.base + '#'
  const { roots, subjects, rootsHash } = serializer.rootSubjects(sts)
  const withDefault = flags.indexOf('d') < 0 && serializer.defaultNamespace
  const context = {}

  const isIri = text => /^[a-z].*?:./.test(text)
  const nameOf = term => {
    const text = serializer.symbolToN3(term)
    if (text[0] === '<') return text.slice(1, -1)
    if (text[0] === ':') return isIri(serializer.defaultNamespace) ? '0' + text : term.value
    return isIri(term.value.slice(0, term.value.length - text.length + text.indexOf(':') + 1)) ? text : term.value
  }
  // Not a number that loses digits, and nothing that isn't a number.
  const integer = value => {
    const read = /^[+-]?[0-9]+$/.test(value) ? Number(value) : NaN
    return Number.isSafeInteger(read) ? read : undefined
  }
  const literal = ({ value, language, datatype }) => {
    if (flags.indexOf('x') < 0) {
      switch (datatype.value) {
        case XSD + 'integer':
          return (/^[0+][0-9]+$/.test(value) ? undefined : integer(value)) ?? { '@value': value, '@type': datatype.value }
        case XSD + 'decimal':
          return { '@value': /^[+-]?[0-9]+$/.test(value) ? value + '.0' : value, '@type': datatype.value }
        case XSD + 'double': {
          const exponent = /^[+-]?[0-9]*(\.?)[0-9]+$/.exec(value)
          return { '@value': exponent ? value + (exponent[1] ? 'e0' : '.0e0') : value, '@type': datatype.value }
        }
        case XSD + 'boolean':
          return value === '1' || value === 'true'
      }
    }
    if (language) return { '@value': value, '@language': language }
    switch (datatype.value) {
      case XSD + 'string':
        return value
      case XSD + 'boolean':
        if (value === 'true' || value === 'false') return value === 'true'
        break
      case XSD + 'integer':
        if (integer(value) !== undefined) return integer(value)
        break
      case XSD + 'double':
        if (/^[+-]?([0-9]+\.?|[0-9]*\.[0-9]+)([eE][+-]?[0-9]+)?$/.test(value) && isFinite(value)) return Number(value)
    }
    return { '@value': value, '@type': nameOf(datatype) }
  }
  const object = term => {
    switch (term.termType) {
      case 'Literal':
        return literal(term)
      case 'Collection':
        return listNodes({ '@list': term.elements.map(object) }, false)
      case 'BlankNode':
        return rootsHash[term.toNT()] === undefined ? properties(term, {}) : { '@id': term.toNT() }
      case 'NamedNode':
        return { '@id': nameOf(term) }
      default:
        throw new Error("Can't serialize object of type " + term.termType + ' into JSON-LD')
    }
  }
  const properties = (subject, node) => {
    for (const st of subjects[serializer.toStr(subject)] || []) {
      const isType = st.predicate.value === RDF + 'type' && flags.indexOf('t') < 0
      const key = isType ? '@type' : nameOf(st.predicate)
      let value = object(st.object)
      if (isType && value['@id'] !== undefined) value = value['@id']
      if (node[key] === undefined) node[key] = value
      else if (Array.isArray(node[key])) node[key].push(value)
      else node[key] = [node[key], value]
    }
    return node
  }
  const nodes = roots.map(subject => {
    if (subject.termType === 'BlankNode' && !serializer.incoming[subject]) return properties(subject, {})
    if (subject.termType === 'Collection') {
      return properties(subject, listNodes({ '@list': subject.elements.map(object) }, true))
    }
    const { '@id': id } = object(subject)
    return properties(subject, { '@id': id })
  })

  if (withDefault && isIri(serializer.defaultNamespace)) context[0] = serializer.defaultNamespace
  for (const uri in prefixes) {
    if (!Object.prototype.hasOwnProperty.call(prefixes, uri) || !serializer.namespacesUsed[uri]) continue
    if (isIri(uri)) context[prefixes[uri]] = uri
  }
  const document = Object.keys(context).length ? { '@context': context } : {}
  return Object.assign(document, nodes.length === 1 ? nodes[0] : { '@graph': nodes })
}

/** A list in a list, or as a subject, becomes nodes with `rdf:first` and `rdf:rest`. */
function listNodes (container, always) {
  const list = container['@list']
  if (list === undefined || (!always && !list.some(x => x['@list'] !== undefined))) return container
  let rest = { '@id': RDF + 'nil' }
  for (let i = list.length - 1; i >= 0; i--) rest = { [RDF + 'first']: listNodes(list[i], true), [RDF + 'rest']: rest }
  return rest
}

function ascending (length) {
  return Array.from({ length }, (_, i) => i)
}

/** Sort statements in place, in the order of `heavyCompareSPO`. */
function sortStatements (sts, kb) {
  // IRIs are compared by the rules of a language, which takes long. So each of them is
  // compared while the list of all IRIs is sorted, and then only its place in that list.
  const places = new Map()
  const parts = ['subject', 'predicate', 'object']
  for (let i = 0; i < sts.length; i++) {
    for (const part of parts) {
      const uri = sts[i][part].uri
      if (uri) places.set(uri, 0)
    }
  }
  const nameOf = uri => TYPE[uri] || uri
  const uris = Array.from(places.keys()).sort((a, b) => nameOf(a).localeCompare(nameOf(b)))
  let place = 0
  uris.forEach((uri, i) => {
    if (i === 0 || nameOf(uris[i - 1]).localeCompare(nameOf(uri)) !== 0) place++
    places.set(uri, place)
  })
  const rows = new Uint32Array(sts.length * 3)
  for (let i = 0; i < sts.length; i++) {
    for (let j = 0; j < 3; j++) rows[i * 3 + j] = places.get(sts[i][parts[j]].uri) || 0
  }

  const compareBlank = blankNodes(kb)
  const order = ascending(sts.length).sort((a, b) => {
    for (let j = 0; j < 3; j++) {
      const x = rows[a * 3 + j]
      const y = rows[b * 3 + j]
      if (x && y) {
        if (x !== y) return x - y
        continue
      }
      const s = sts[a][parts[j]]
      const t = sts[b][parts[j]]
      const result = s.termType === 'BlankNode' && t.termType === 'BlankNode'
        ? compareBlank(s, t)
        : heavyCompare(s, t, kb, TYPE)
      if (result) return result
    }
    return a - b
  })
  const sorted = order.map(i => sts[i])
  for (let i = 0; i < sorted.length; i++) sts[i] = sorted[i]
}

/** How `heavyCompare` puts blank nodes in order: by the statements around them. */
function blankNodes (kb) {
  const signatures = new Map()
  const name = x => x.termType === 'BlankNode' ? null : x
  const text = st => name(st.subject) + ' ' + name(st.predicate) + ' ' + name(st.object)
  const signature = x => {
    let known = signatures.get(x.value)
    if (known === undefined) {
      known = kb.statementsMatching(x).map(text).concat(kb.statementsMatching(undefined, undefined, x).map(text))
        .sort().join('\n')
      signatures.set(x.value, known)
    }
    return known
  }
  return (x, y) => {
    const comparison = Object.prototype.hasOwnProperty.call(kb, 'compareTerms')
      ? kb.compareTerms(x, y)
      : x.compareTerm(y)
    if (comparison === 0) return 0
    const a = signature(x)
    const b = signature(y)
    return a > b ? 1 : a < b ? -1 : comparison
  }
}
