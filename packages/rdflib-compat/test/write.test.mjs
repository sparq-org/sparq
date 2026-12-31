import assert from 'node:assert/strict'
import test from 'node:test'
import { DOCUMENTS, engine, meaning, ours, Random, rounds, sayStore, statement, SUBJECTS, Terms, theirs, turtle } from './random.mjs'

const TYPES = ['text/turtle', 'text/n3', 'application/n-triples', 'application/n-quads', 'application/rdf+xml', 'application/ld+json']
const FLAGS = [undefined, undefined, 'o', 'd', 'r', 'p', 'e', 'k', 'n', 'u', '/', 'x', 't', 's', 'i']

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

/** Whether rdflib.js leaves out a blank node, as one in a ring, or writes one as if it were several. */
function losesNodes (statements) {
  const next = new Map()
  const mentioned = new Map()
  const described = new Set(statements.map(st => st.subject.value))
  let nested = false
  for (const { subject, object } of statements) {
    const to = (object.termType === 'Collection' ? object.elements : [object]).filter(x => x.termType === 'BlankNode').map(x => x.value)
    if (subject.termType === 'BlankNode') next.set(subject.value, (next.get(subject.value) || []).concat(to))
    to.forEach(x => mentioned.set(x, (mentioned.get(x) || 0) + 1))
    // It doesn't look for blank nodes in a list in a list.
    nested ||= object.elements?.some(x => x.elements?.some(function some (y) {
      return y.termType === 'BlankNode' || y.elements?.some(some)
    }))
  }
  const reaches = (from, goal, seen = new Set()) => (next.get(from) || []).some(x =>
    x === goal || (!seen.has(x) && seen.add(x) && reaches(x, goal, seen)))
  return nested || [...next.keys()].some(x => reaches(x, x)) || [...mentioned].some(([x, times]) => times > 1 && !described.has(x))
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
  if (losesNodes(a.statements.filter(st => !target || st.graph.value === target)) || a.statements.some(st => st.subject.termType === 'Collection')) return
  // Here rdflib.js leaves out lists in lists, and here also other elements.
  const without = { 'application/n-triples': /Collection/, 'application/n-quads': /Collection/, 'application/rdf+xml': /./ }[type]
  if (a.statements.some(st => st.object.elements?.some(x => without?.test(x.termType)))) return
  // And here it makes something else of a class that has no name, and of a node in another one.
  const isType = st => st.predicate.value.endsWith('#type')
  if (type === 'application/ld+json' && a.statements.some(st => isType(st) && st.object.termType !== 'NamedNode')) return
  if (type === 'application/rdf+xml' && a.statements.some(st => st.object.termType === 'BlankNode')) return
  const about = `store ${i} as ${type}, flags ${flags}, base ${base}`
  const x = write(ours, a, type, target, base, options)
  let y = write(theirs, b, type, target, base, options)
  // rdflib.js writes halves of characters, which also changes where a line ends.
  const whole = /xml|json/.test(type) ? y : y.replace(/\\u(d8..)\\u(d[c-f]..)/g, (_, ...halves) =>
    String.fromCharCode(...halves.slice(0, 2).map(code => parseInt(code, 16))))
  if (/turtle|n3$/.test(type) && whole !== y) return
  y = whole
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
      if (random.chance(5)) kb.compareTerms = (x, y) => y.compareTerm(x)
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
  const prefix = '@prefix : <http://e.org/#>. '
  const texts = [
    '{ :a :p :b, [ :q 1 ] } => { ?x :q "y" } . :s :says { :b a :T } .',
    '{ :a :p 1 . :b :p 2 . :c :p :d, 3 } => { } . { } => { :a :q { :b :p 5 . :c :p 6 } } .',
    '{ ?long-name-1 :a-property ?long-name-2 . ?long-name-2 :a-property ?long-name-3 . } => { ?long-name-1 :a-property ?long-name-3 } .'
  ]
  for (const text of texts) {
    const [a, b] = [ours, theirs].map(library => {
      const kb = library.graph()
      library.parse(prefix + text, kb, 'http://e.org/', 'text/n3')
      return write(library, kb, 'text/n3', undefined, 'http://e.org/')
    })
    assert.equal(a, b)
    assert.match(a, /=>/)
  }
})

test('lines end at the same place', () => {
  const read = text => {
    const [a, b] = [ours, theirs].map(library => {
      library.BlankNode.nextId = 1000
      const kb = library.graph()
      library.parse(text, kb, 'http://e.org/', 'text/turtle')
      return write(library, kb, 'text/turtle', undefined, 'http://e.org/')
    })
    assert.equal(a, b)
  }
  for (let n = 1; n < 90; n++) {
    const word = '"' + 'x'.repeat(n) + '"'
    read(`<#s> <#p> ${word}, 5 ; <#q> 1, ${word}, <#o> ; <#r> [ <#p> ${word}, 7 ; <#q> ( ${word} 8 9 ) ] .`)
    read(`<#s> <#p> ${word} .`)
  }
  // From some depth on, rdflib.js uses several lines for what one could hold.
  for (let depth = 6; depth < 16; depth++) {
    for (let n = 0; n < 24; n++) {
      read(`<#s> <#p> ${'( '.repeat(depth)}${'1 '.repeat(n)}${') '.repeat(depth)}, 2 .`)
      read(`<#s> <#p> ${'( '.repeat(depth)}<#${'x'.repeat(n)}> 5 ${') '.repeat(depth)}.`)
    }
  }
})

test('a random store says the same when it is written and read again', async () => {
  // The parser of rdflib.js has no literal after `=`, which only N3 has.
  const types = TYPES.filter(type => type !== 'text/n3')
  for (let i = 0; i < rounds(1500); i++) {
    const random = new Random(i)
    const terms = new Terms(ours)
    const type = types[i % types.length]
    const kb = ours.graph()
    for (let n = random.below(8); n >= 0; n--) {
      const [s, p, o] = statement(random)
      const subject = random.chance(5) ? [random.of(SUBJECTS), 'text x'] : s
      kb.add(terms.term(subject), terms.term(p), terms.term(o), terms.term(DOCUMENTS[0]))
    }
    const base = random.of([DOCUMENTS[0], DOCUMENTS[1]]).slice(4)
    let text
    try {
      text = ours.serialize(null, kb, base, type)
    } catch (error) {
      // Not every IRI can be the name of an element in RDF/XML.
      if (type === 'application/rdf+xml' && error.message.includes('qname')) continue
      throw error
    }
    // The reader of rdflib.js takes the space in such an element for a value.
    if (/parseType="(Resource|Collection)">\s*<\//.test(text)) continue
    const again = ours.graph()
    await new Promise((resolve, reject) => ours.parse(text, again, base, type, error => error ? reject(error) : resolve()))
    assert.deepEqual(meaning(again), meaning(kb), `store ${i} as ${type}\n${text}`)
  }
})

test('nodes in nodes are laid out the same at each depth', () => {
  // From some depth on rdflib.js uses several lines for what one could hold.
  for (let i = 0; i < rounds(600); i++) {
    const random = new Random(i)
    let text = random.of(['5', '"x"', '<#a>', '()', '[]', '"""a "b" that is long enough"""', '1.5, 2, 3'])
    for (let depth = random.below(28); depth >= 0; depth--) {
      const more = random.chance(20) ? random.of([' ; <#q> <#b>', ', 7', ', <#c>', ' ; <#q> ( 1 2 )', ' ; <#long-name-of-a-property> "some text"']) : ''
      // Of a list in a list rdflib.js forgets the blank nodes.
      text = random.chance(60) || text.includes(',') || (text[0] === '(' && text.includes('[')) ? `[ <#p> ${text}${more} ]` : `( ${text} )`
    }
    const [a, b] = [ours, theirs].map(library => {
      library.BlankNode.nextId = 1000
      const kb = library.graph()
      library.parse(`<#s> <#p> ${text} .`, kb, 'http://e.org/', 'text/turtle')
      return write(library, kb, 'text/turtle', undefined, 'http://e.org/')
    })
    assert.equal(a, b, text)
  }
})

test('lists keep their elements', async () => {
  const text = '@prefix : <http://e.org/>. (:a (1) "x" [ :q :f ]) :p :b ; :q () . () :p :c . :d :p (:e (2 "y")), (:d :e) .'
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
    if (type === 'text/turtle') assert.match(written, /^\( <\/a> \( 1 \) "x" \[ <\/q> <\/f> \] \)/m)
    for (const value of ['a', 'b', 'c', 'd', 'e', 'f'].map(name => 'http://e.org/' + name).concat('1', '2', 'x', 'y')) assert.ok(elements.has(value), `${value} in ${type}:\n${written}`)
  }
})

test('nodes that lead back to themselves are written', async () => {
  const texts = [
    ':a :p ( :a ) .', ':a :p ( _:b ) . _:b :q _:c . _:c :r ( :a ) .', '_:b :p ( _:b ) .', ':s :p _:a . _:a :p _:b . _:b :p _:a .',
    ':a :p ( :b ) . :b :p ( :c ) . :c :p ( :b ) .', ':a :p ( ( _:b ) ) . _:b :p ( ( _:c ) ) . _:c :p _:b, _:d . :e :p _:d .'
  ]
  for (const text of texts) {
    for (const type of ['text/turtle', 'application/n-triples', 'application/ld+json', 'application/rdf+xml']) {
      const kb = ours.graph()
      ours.parse('@prefix : <http://e.org/#>. ' + text, kb, 'http://e.org/', 'text/turtle')
      const written = ours.serialize(null, kb, 'http://e.org/', type)
      const again = ours.graph()
      await new Promise((resolve, reject) => ours.parse(written, again, 'http://e.org/', type, error => error ? reject(error) : resolve()))
      assert.deepEqual(meaning(again), meaning(kb), written)
    }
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
