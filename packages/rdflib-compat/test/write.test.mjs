import assert from 'node:assert/strict'
import test from 'node:test'
import { DOCUMENTS, engine, ours, Random, rounds, sayStore, statement, Terms, theirs, turtle } from './random.mjs'

const TYPES = ['text/turtle', 'text/n3', 'application/n-triples', 'application/n-quads', 'application/rdf+xml', 'application/ld+json']
const FLAGS = [undefined, undefined, 'o', 'd', 'r', 'p', 'e', 'k', 'n', 'u', '/', 'x', 't']

function write (library, kb, type, target, base, options) {
  let text
  try {
    text = library.serialize(target && library.sym(target), kb, base, type, undefined, options)
  } catch (error) {
    text = 'error: ' + error.message.split('\n')[0]
  }
  // Lists get numbers when they are written as statements.
  const names = new Map()
  return text.replace(/\b_:n\d+\b|(?<=nodeID=")n\d+/g, name => {
    if (!names.has(name)) names.set(name, 'node' + names.size)
    return names.get(name)
  })
}

/** Whether blank nodes form a ring, which rdflib.js leaves out, as it does with lists that are subjects. */
function hasRing (kb) {
  const next = new Map()
  for (const { subject, object } of kb.statements) {
    if (subject.termType !== 'BlankNode') continue
    const to = (object.termType === 'Collection' ? object.elements : [object]).filter(x => x.termType === 'BlankNode')
    next.set(subject.value, (next.get(subject.value) || []).concat(to.map(x => x.value)))
  }
  const reaches = (from, goal, seen = new Set()) => (next.get(from) || []).some(x =>
    x === goal || (!seen.has(x) && seen.add(x) && reaches(x, goal, seen)))
  return [...next.keys()].some(x => reaches(x, x))
}

function compare (i, make) {
  const random = new Random(i)
  const type = TYPES[i % TYPES.length]
  const flags = random.of(FLAGS)
  const target = random.chance(70) ? DOCUMENTS[0].slice(4) : undefined
  const base = random.of([undefined, 'http://example.org/', 'http://example.org/doc1', 'http://example.org/deep/base#x'])
  const options = { flags, namespaces: random.chance(30) ? { my: 'http://example.org/', o: 'http://other.example/ns#' } : undefined }
  const [a, b] = [ours, theirs].map(library => {
    library.BlankNode.nextId = 1000 // Lists are sorted by their numbers.
    return make(library)
  })
  if (hasRing(a) || a.statements.some(st => st.subject.termType === 'Collection')) return
  // Here rdflib.js leaves out lists in lists, and here also other elements.
  const without = { 'application/n-triples': /Collection/, 'application/n-quads': /Collection/, 'application/rdf+xml': /./ }[type]
  if (a.statements.some(st => st.object.elements?.some(x => without?.test(x.termType)))) return
  const about = `store ${i} as ${type}, flags ${flags}, base ${base}`
  const [x, y] = [write(ours, a, type, target, base, options), write(theirs, b, type, target, base, options)]
  // Writing puts the statements in order, also in the store.
  assert.deepEqual(sayStore(a), sayStore(b), about)
  return { x, y, about }
}

test('random stores are written the same in every format', () => {
  let failed = 0
  const total = rounds(3000)
  for (let i = 0; i < total; i++) {
    const result = compare(i, library => {
      const random = new Random(i)
      const terms = new Terms(library)
      const kb = library.graph()
      for (let n = random.below(12); n >= 0; n--) {
        const [s, p, o] = statement(random)
        kb.add(terms.term(s), terms.term(p), terms.term(o), terms.term(random.chance(80) ? DOCUMENTS[0] : DOCUMENTS[1]))
      }
      return kb
    })
    if (!result) continue
    const { x, y, about } = result
    if (y.startsWith('error')) failed++
    else assert.equal(x, y, about)
  }
  assert.ok(failed < total / 10, `${failed} that rdflib.js can't write`)
})

test('random documents are written the same after they are read', t => {
  // The parser of rdflib.js, because the engine names some nodes otherwise.
  const wasm = engine.use(null)
  t.after(() => engine.use(wasm))
  for (let i = 0; i < rounds(1200); i++) {
    const text = turtle(new Random(i))
    const result = compare(i, library => {
      const kb = library.graph()
      library.parse(text, kb, DOCUMENTS[0].slice(4), 'text/turtle')
      return kb
    })
    if (result && !result.y.startsWith('error')) assert.equal(result.x, result.y, result.about + '\n' + text)
  }
})

test('statements in quoted graphs are written the same', () => {
  const [a, b] = [ours, theirs].map(library => {
    const kb = library.graph()
    library.parse('@prefix : <http://e.org/#>. { :a :p :b, [ :q 1 ] } => { ?x :q "y" } . :s :says { :b a :T } .', kb, 'http://e.org/', 'text/n3')
    return write(library, kb, 'text/n3', undefined, 'http://e.org/')
  })
  assert.equal(a, b)
  assert.match(a, /=>/)
})

test('lists keep their elements', async () => {
  const text = '@prefix : <http://e.org/>. (:a (1) "x") :p :b ; :q () . () :p :c . :d :p (:e (2 "y")), (:d :e) .'
  for (const type of ['text/turtle', 'application/n-triples', 'application/ld+json', 'application/rdf+xml']) {
    const kb = ours.graph()
    ours.parse(text, kb, 'http://e.org/', 'text/turtle')
    const written = ours.serialize(null, kb, 'http://e.org/', type)
    const again = ours.graph()
    await new Promise((resolve, reject) => ours.parse(written, again, 'http://e.org/', type, error => error ? reject(error) : resolve()))
    // Read again, a list can be one term or two statements for each element.
    const elements = new Set(again.statements.flatMap(st => [st.subject, st.object]).flatMap(function all (x) {
      return x.termType === 'Collection' ? x.elements.flatMap(all) : [x.value]
    }))
    for (const value of ['a', 'b', 'c', 'd', 'e'].map(name => 'http://e.org/' + name).concat('1', '2', 'x', 'y')) assert.ok(elements.has(value), `${value} in ${type}:\n${written}`)
  }
})

test('what rdflib.js changes or leaves out is written as it is', () => {
  const E = 'http://e.org/'
  const kb = ours.graph()
  ours.parse(`@prefix : <${E}> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
    _:a :next _:b . _:b :next _:c . _:c :next _:a .
    :s :flag "true"^^xsd:boolean ; :big 12345678901234567890 ; :odd "many"^^xsd:integer, "INF"^^xsd:double .`, kb, E, 'text/turtle')
  const again = type => new Promise((resolve, reject) => {
    const copy = ours.graph()
    ours.parse(ours.serialize(null, kb, E, type), copy, E, type, error => error ? reject(error) : resolve(copy))
  })
  const plain = store => store.statements.filter(st => st.subject.termType === 'NamedNode')
    .map(st => st.object.value.replace('true', '1')).sort()
  return Promise.all(['application/n-triples', 'application/ld+json'].map(async type => {
    const copy = await again(type)
    assert.equal(copy.length, kb.length, type)
    assert.deepEqual(plain(copy), plain(kb), type)
  })).then(() => {
    assert.match(ours.serialize(null, kb, E, 'text/turtle'), /flag> true|:flag true/)
  })
})
