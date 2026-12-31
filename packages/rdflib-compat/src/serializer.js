/**
 * The writer of rdflib.js, which does each piece of work once.
 *
 * rdflib.js puts the text of both statements together for each comparison while it sorts them,
 * reads each subject back from that text, works out the short form of an IRI each time the IRI
 * occurs, and makes JSON-LD by reading its own Turtle again. The documents are the same,
 * character for character, but for the cases in which rdflib.js writes something else than what is
 * in the store. The README lists them.
 */
import createSerializer, { Serializer } from './serializer-rdflib'
import { heavyCompareSPO } from './utils-js'

export { Serializer }
export default createSerializer

const proto = Serializer.prototype
const { atomicTermToN3, explicitURI, statementsToXML, stringToN3, symbolToN3 } = proto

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
  return wholeCharacters(stringToN3.call(this, str, flags))
}

proto.explicitURI = function (uri) {
  return wholeCharacters(explicitURI.call(this, uri))
}

/** rdflib.js writes an escape for each half of a character such as an emoji, which no other program reads. */
function wholeCharacters (text) {
  return text.replace(/\\u(d[89ab]..)\\u(d[c-f]..)/g, (_, ...halves) =>
    String.fromCharCode(...halves.slice(0, 2).map(code => parseInt(code, 16))))
}

proto.statementsToN3 = function (sts) {
  sortStatements(sts, this.store)
  if (this.base && !this.defaultNamespace) this.defaultNamespace = this.base + '#'
  return remembering(this, () => {
    const text = turtle(this, sts)
    let prefixes = ''
    if (this.flags.indexOf('d') < 0 && this.defaultNamespace) {
      prefixes += '@prefix : ' + this.explicitURI(this.defaultNamespace) + '.\n'
    }
    for (const uri in this.prefixes) {
      if (!Object.prototype.hasOwnProperty.call(this.prefixes, uri) || !this.namespacesUsed[uri]) continue
      prefixes += '@prefix ' + this.prefixes[uri] + ': ' + this.explicitURI(uri) + '.\n'
    }
    return prefixes + '\n' + text
  })
}

const WIDTH = 80
const INDENT = 4
/** After one of these a full stop would be read as part of the word. */
const JOINS_DOT = '0123456789.:'

/** The statements in Turtle or N3, without the prefixes. */
function turtle (serializer, sts) {
  const { flags } = serializer
  const verbs = {}
  if (flags.indexOf('s') < 0) verbs['http://www.w3.org/2002/07/owl#sameAs'] = '='
  if (flags.indexOf('t') < 0) verbs[RDF + 'type'] = 'a'
  if (flags.indexOf('i') < 0) verbs['http://www.w3.org/2000/10/swap/log#implies'] = '=>'

  const trees = statements => {
    const stats = serializer.rootSubjects(statements)
    return stats.roots.map(root => root.termType === 'BlankNode' && !stats.incoming[root]
      ? group(['[', properties(root, stats), ']', '.'])
      : group([term(root, stats), properties(root, stats), '.']))
  }
  const properties = (subject, stats) => {
    const parts = []
    let objects = []
    let last = null
    for (const { predicate, object: value } of stats.subjects[serializer.toStr(subject)] || []) {
      const uri = predicate.uri
      if (uri === last) {
        objects.push(',')
      } else {
        if (last) {
          parts.push(group(objects), ';')
          objects = []
        }
        parts.push(verbs[uri] || term(predicate, stats))
      }
      last = uri
      objects.push(object(value, stats))
    }
    parts.push(group(objects))
    return group(parts)
  }
  const object = (node, stats) => {
    if (node.termType !== 'BlankNode' || isNamed(node, stats)) return term(node, stats)
    return stats.subjects[serializer.toStr(node)] ? group(['[', properties(node, stats), ']']) : '[]'
  }
  const term = (node, stats) => {
    switch (node.termType) {
      case 'Graph':
        return group(['{', ...trees(node.statements), '}'])
      case 'Collection':
        return group(['(', ...node.elements.map(element => group([object(element, stats)])), ')'])
      default:
        return serializer.atomicTermToN3(node)
    }
  }

  let text = ''
  for (const tree of trees(sts)) text += fits(tree, -1) ? tree.line + '\n\n' : inLines(tree, -1) + '\n'
  return text
}

/** Whether a blank node needs its name, because several statements or lists mention it. */
function isNamed (node, { rootsHash, incoming }) {
  return rootsHash[node.toNT()] !== undefined || (incoming[node] && incoming[node].length > 1)
}

/**
 * Words, and groups of words, that belong together. `line` is their text in one line, if one can
 * hold it, and `end` its last character. `words` is how many words there are, and `depth` how many
 * groups are around the innermost of them.
 */
function group (parts) {
  let line = ''
  let end = ' '
  let words = 0
  let depth = 0
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i]
    let text = part
    let last
    if (typeof part === 'string') {
      last = part[part.length - 1]
      words++
    } else {
      text = part.line
      last = part.end
      words += part.words
      if (part.depth > depth) depth = part.depth
    }
    if (text === undefined || line.length + text.length > WIDTH + INDENT) return { parts, line: undefined, end, words, depth, lines: undefined }
    if (i > 0 && text !== ',' && text !== ';' && (text !== '.' || JOINS_DOT.includes(end))) line += ' '
    line += text
    end = last
  }
  return { parts, line, end, words, depth: depth + 1, lines: undefined }
}

/** Whether a group inside one at this level is written in one line. */
function fits (part, level) {
  const width = WIDTH - INDENT * level
  if (part.line === undefined || part.line.length >= width || part.line.includes('"""')) return false
  // rdflib.js writes the group in several lines first, and leaves it so if they are very long.
  const most = part.line.length + part.words * (INDENT * (level + part.depth) + 2)
  return most < 10 * width || inLines(part, level).length + 1 < 10 * width
}

/** A group inside one at this level in several lines. */
function inLines (part, level) {
  if (part.lines === undefined) part.lines = layOut(part.parts, level + 1)
  return part.lines
}

/** The parts of a group at this level in lines, without a line break at the end. */
function layOut (parts, level) {
  const margin = INDENT * level
  let text = ''
  let end = '' // the last character
  let length = Infinity // of the last line, if there is room for more in it
  for (const part of parts) {
    let word = part
    if (typeof part !== 'string') {
      if (!fits(part, level)) {
        const lines = inLines(part, level)
        text += (text && '\n') + lines
        end = lines[lines.length - 1]
        length = Infinity
        continue
      }
      word = part.line
    }
    if (text && (word === ',' || word === ';' || word === '.')) {
      const gap = word === '.' && JOINS_DOT.includes(end) ? ' ' : ''
      text += gap + word
      length += gap.length + 1
    } else if (length < margin + INDENT || (length + word.length + 1 < WIDTH && end !== ';' && end !== '.')) {
      text += ' ' + word // still in the same line
      length += word.length + 1
    } else {
      text += (text && '\n') + ' '.repeat(margin) + word
      length = margin + word.length
    }
    end = word[word.length - 1]
  }
  return text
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
 * RDF/XML: it has no form for a list as a subject, leaves out each element that has no statements
 * of its own, and never ends with one that leads back to the list.
 */
function listsAsStatements (factory, sts) {
  const nodes = new Set()
  if (!sts.some(st => st.subject.termType === 'Collection' || st.object.termType === 'Collection')) return { nodes, statements: sts }
  const described = new Map() // and what is written inside
  for (const { subject, object } of sts) {
    const text = subject.toNT()
    if (!described.has(text)) described.set(text, [])
    if (object.termType === 'Collection') described.get(text).push(...object.elements.map(String))
    else if (object.termType === 'BlankNode') described.get(text).push(object.toNT())
  }
  const leadsBack = (list, subject) => {
    const seen = new Set(list.elements.map(String))
    for (const text of seen) (described.get(text) || []).forEach(x => seen.add(x))
    return seen.has(subject.toNT())
  }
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
    const o = object.termType === 'Collection' && (leadsBack(object, subject) ||
      !object.elements.every(x => /Node$/.test(x.termType) && described.has(x.toNT())))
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

/** Call `visit` with a term if it is a blank node, or with those in a list. */
function eachBlankNode (term, visit) {
  if (term.termType === 'BlankNode') visit(term)
  else if (term.termType === 'Collection') term.elements.forEach(x => eachBlankNode(x, visit))
}

proto.rootSubjects = function (sts) {
  const incoming = {}
  const subjects = {}
  const first = new Map()
  const mention = (term, subject) => eachBlankNode(term, x => {
    const node = String(x)
    if (!Object.prototype.hasOwnProperty.call(incoming, node)) incoming[node] = []
    incoming[node].push(subject)
    if (this[ALONE] && this[ALONE].has(node)) incoming[node].push(subject)
  })
  let last
  let same
  for (let i = 0; i < sts.length; i++) {
    const { subject, object } = sts[i]
    if (object.termType === 'Collection' || object.termType === 'BlankNode') mention(object, subject)
    if (subject !== last) {
      const text = this.toStr(subject)
      same = subjects[text]
      if (!same) {
        same = subjects[text] = []
        first.set(text, subject)
        if (subject.termType === 'Collection') mention(subject, subject)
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
      const look = term => eachBlankNode(term, y => {
        const text = y.toNT()
        if (rootsHash[text] || reached.has(text)) return
        reached.add(text)
        open.push(text)
      })
      if (first.get(start).termType === 'Collection') look(first.get(start))
      while (open.length) (subjects[open.pop()] || []).forEach(st => look(st.object))
    }
    roots.forEach(y => reach(this.toStr(y)))
    for (const text of inside) {
      if (reached.has(text)) continue
      const node = first.get(text)
      root(text, node)
      incoming[node].push(node) // Mentioned once, a node is written there in RDF/XML.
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
  const stats = serializer.rootSubjects(sts)
  const { roots, subjects } = stats
  const withDefault = flags.indexOf('d') < 0 && serializer.defaultNamespace
  const context = {}

  const isIri = text => /^[a-z].*?:./.test(text)
  const nameOf = term => {
    const text = serializer.symbolToN3(term)
    if (text[0] === '<') return text.slice(1, -1).replace(/\\u([0-9a-f]{4})/g, (_, code) => String.fromCharCode(parseInt(code, 16)))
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
        return isNamed(term, stats) ? { '@id': term.toNT() } : properties(term, {})
      case 'NamedNode':
        return { '@id': nameOf(term) }
      default:
        throw new Error("Can't serialize object of type " + term.termType + ' into JSON-LD')
    }
  }
  const properties = (subject, node) => {
    for (const st of subjects[serializer.toStr(subject)] || []) {
      const isType = st.predicate.value === RDF + 'type' && flags.indexOf('t') < 0
      let key = isType ? '@type' : nameOf(st.predicate)
      let value = object(st.object)
      if (isType) {
        if (value['@id'] === undefined) key = nameOf(st.predicate)
        else value = value['@id']
      }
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

/** The kinds of terms in the order of `heavyCompareSPO`, which has no clear one for other kinds. */
const KINDS = ['Literal', 'Collection', 'NamedNode', 'BlankNode']

/** Sort statements in place, in the order of `heavyCompareSPO`. */
function sortStatements (sts, kb) {
  // Comparing two IRIs by the rules of a language takes long, and so does comparing two blank
  // nodes. So only the list of all terms is sorted, and the statements by the places in it.
  const terms = [] // one for each kind and text
  const numbers = KINDS.map(() => new Map())
  const columns = ['subject', 'predicate', 'object'].map(part => {
    const column = new Uint32Array(sts.length)
    let last
    let number
    for (let i = 0; i < sts.length; i++) {
      const term = sts[i][part]
      if (term !== last) {
        const known = numbers[KINDS.indexOf(term.termType)]
        if (!known) return undefined
        number = known.get(term.value)
        if (number === undefined) {
          number = terms.push(term) - 1
          known.set(term.value, number)
        }
        last = term
      }
      column[i] = number
    }
    return column
  })
  if (columns.includes(undefined) || Object.prototype.hasOwnProperty.call(kb, 'compareTerms')) {
    sts.sort((x, y) => heavyCompareSPO(x, y, kb, TYPE))
    return
  }

  const places = new Uint32Array(terms.length)
  let place = 0
  const nameOf = uri => TYPE[uri] || uri
  const compare = [
    (x, y) => x.compareTerm(y),
    (x, y) => x.compareTerm(y),
    (x, y) => nameOf(x.uri).localeCompare(nameOf(y.uri)),
    blankNodes(kb)
  ]
  numbers.forEach((known, kind) => {
    let last
    for (const number of Array.from(known.values()).sort((a, b) => compare[kind](terms[a], terms[b]))) {
      if (last === undefined || compare[kind](terms[last], terms[number]) !== 0) place++
      places[number] = place
      last = number
    }
  })

  // Statements that are in order by one part stay so while they are sorted by the one before it.
  let order = Uint32Array.from(sts.keys())
  for (const column of columns.reverse()) {
    const starts = new Uint32Array(place + 2)
    for (let i = 0; i < column.length; i++) starts[places[column[i]] + 1]++
    for (let i = 1; i < starts.length; i++) starts[i] += starts[i - 1]
    const next = new Uint32Array(order.length)
    for (const i of order) next[starts[places[column[i]]]++] = i
    order = next
  }
  const sorted = Array.from(order, i => sts[i])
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
    const a = signature(x)
    const b = signature(y)
    return a > b ? 1 : a < b ? -1 : x.compareTerm(y)
  }
}
