import assert from 'node:assert/strict'
import test from 'node:test'
import { changed, engine, ours, Random, rounds, sayStore, say, theirs, turtle } from './random.mjs'

const DOC = 'http://example.org/dir/doc'
const wasm = engine.use(null)
engine.use(wasm)

/** What a library makes of a document, or which error it gives. */
function read (library, text, { type = 'text/turtle', kb = library.graph(), doc = DOC } = {}) {
  const calls = []
  kb.addDataCallback(st => calls.push(say(st.subject)))
  let error
  try {
    library.parse(text, kb, doc, type)
  } catch (e) {
    error = e.message.split('\n')[0]
  }
  return { error, calls: calls.length, ...sayStore(kb) }
}

/** Run something and tell how many documents the engine read meanwhile. */
function counting (run) {
  let count = 0
  engine.use({
    turtleForRdflib (...args) {
      const table = wasm.turtleForRdflib(...args)
      if (table) count++
      return table
    }
  })
  try {
    run()
  } finally {
    engine.use(wasm)
  }
  return count
}

test('the engine is there in Node.js without waiting', async () => {
  assert.ok(wasm)
  assert.equal(await ours.ready(), true)
})

test('random documents give the same store as in rdflib.js, and all are read by the engine', () => {
  const total = rounds(1500)
  const read_ = counting(() => {
    for (let i = 0; i < total; i++) {
      const text = turtle(new Random(i))
      assert.deepEqual(read(ours, text), read(theirs, text), `document ${i}:\n${text}`)
    }
  })
  assert.equal(read_, total)
})

test('documents that say nothing, or the same in two ways, give the same store', () => {
  for (const text of [
    '',
    '# nothing',
    '@prefix ex: <http://e.org/> .',
    '<#a> <#p> <#b>, <#b> . <#a> <#p> <#b> .',
    '<#a> <#p> 1e0, 1.0e0, 1.0e+0, 1, 01, 1.0 .',
    '<#a> <#p> 1e0, "1"^^<http://www.w3.org/2001/XMLSchema#double> .',
    '<#a> <#p> true, "1"^^<http://www.w3.org/2001/XMLSchema#boolean>, "true" .'
  ]) {
    assert.deepEqual(read(ours, text), read(theirs, text), text)
    const kbs = [ours, theirs].map(library => {
      const kb = library.graph()
      library.parse(text, kb, DOC, 'text/turtle')
      return Object.keys(kb.whyIndex)
    })
    assert.deepEqual(kbs[0], kbs[1], text)
  }
})

test('lists in lists get their numbers in the order of rdflib.js', () => {
  const numbers = library => {
    const kb = library.graph()
    library.parse('<#a> <#p> ( (1) ((2) 3) ), (4) . (5) <#p> ((6)) .', kb, DOC, 'text/turtle')
    const found = []
    const visit = term => {
      if (term.termType !== 'Collection') return
      found.push(Number(term.id))
      term.elements.forEach(visit)
    }
    for (const st of kb.statements) [st.subject, st.object].forEach(visit)
    return found.map(id => id - Math.min(...found))
  }
  assert.deepEqual(numbers(ours), numbers(theirs))
})

test('without the engine, they give the same store too', () => {
  engine.use(null)
  try {
    for (let i = 0; i < rounds(300); i++) {
      const text = turtle(new Random(i))
      assert.deepEqual(read(ours, text), read(theirs, text), `document ${i}:\n${text}`)
    }
  } finally {
    engine.use(wasm)
  }
})

test('documents with a mistake give the same store and the same error', () => {
  let failed = 0
  let better = 0
  const total = rounds(3000)
  for (let i = 0; i < total; i++) {
    const random = new Random(i)
    const text = changed(random, turtle(random))
    if (colonInName(text)) continue
    const a = read(ours, text)
    const b = read(theirs, text)
    if (b.error) failed++
    if (b.error && !a.error) better++ // strict Turtle that rdflib.js can't read; see below
    else assert.deepEqual(a, b, `document ${i}:\n${text}`)
  }
  assert.ok(failed > total / 4, `${failed} documents with an error`)
  assert.ok(better < total / 50, `${better} documents that only this package reads`)
})

/** Whether there is a name like `ex:a:b`, which rdflib.js ends at the second colon. */
function colonInName (text) {
  return /:[^\s<>"]*:/.test(text.replace(/<[^>\s]*>/g, '<>').replace(/"[^"\n]*"/g, '""'))
}

test('N-Triples give the same store', () => {
  const text = `<http://e.org/a> <http://e.org/p> "x\\u00e9 \\"q\\" \\n"@en-GB .
<http://e.org/a> <http://e.org/p> "1.50"^^<http://www.w3.org/2001/XMLSchema#decimal> .
_:b1 <http://e.org/p> _:b2 .
# a note
<http://e.org/a> <http://e.org/p> <http://e.org/a> .
<http://e.org/a> <http://e.org/p> <http://e.org/a> .
`
  const used = counting(() => {
    assert.deepEqual(read(ours, text, { type: 'application/n-triples' }), read(theirs, text, { type: 'application/n-triples' }))
  })
  assert.equal(used, 1)
})

test('lists in N-Triples become collections, also in each other', () => {
  const RDF = 'http://www.w3.org/1999/02/22-rdf-syntax-ns#'
  /** The statements of a list, whose elements are terms or lists. */
  const write = (name, list) => list.flatMap((element, i) => [
    `_:${name}${i} <${RDF}first> ${Array.isArray(element) ? `_:${name}${i}x0` : element} .`,
    `_:${name}${i} <${RDF}rest> ${i + 1 < list.length ? `_:${name}${i + 1}` : `<${RDF}nil>`} .`,
    ...Array.isArray(element) ? write(`${name}${i}x`, element) : []
  ])
  const type = 'application/n-triples'
  const flat = ['<http://e.org/a> <http://e.org/p> _:l0 .', ...write('l', ['"1"', '<http://e.org/b>', '_:c'])]
  assert.deepEqual(read(ours, flat.join('\n'), { type }), read(theirs, flat.join('\n'), { type }))
  for (const broken of [flat.slice(0, -1), flat.slice(0, 1).concat(flat.slice(2)), flat.concat('_:l1 <' + RDF + 'first> "again" .')]) {
    assert.deepEqual(read(ours, broken.join('\n'), { type }), read(theirs, broken.join('\n'), { type }))
  }

  const nested = ['<http://e.org/a> <http://e.org/p> _:l0 .', ...write('l', ['"1"', ['"2"', ['"3"'], '"4"'], '"5"'])]
  for (const lines of [nested, nested.slice().reverse()]) {
    const { statements } = read(ours, lines.join('\n'), { type })
    assert.equal(statements.length, 1)
    assert.equal(statements[0].match(/"\d"/g).join(''), '"1""2""3""4""5"') // rdflib.js loses some
  }

  const long = ['<http://e.org/a> <http://e.org/p> _:l0 .', ...write('l', Array.from({ length: 20000 }, (_, i) => `"${i}"`))]
  const kb = ours.graph()
  ours.parse(long.join('\n'), kb, DOC, type)
  assert.equal(kb.statements[0].object.elements.length, 20000)
})

test('Notation3 is read as rdflib.js reads it', () => {
  for (const text of [
    '@prefix : <#>. { :a :p ?x } => { ?x :q :a }.',
    '@prefix : <#>. @forAll :x. :x = :y.',
    '@prefix : <#>. :a is :p of :b.',
    '@keywords a. @prefix : <#>. x a y.',
    '@prefix : <#>. :a :p 2020-01-01 .'
  ]) assert.deepEqual(read(ours, text, { type: 'text/n3' }), read(theirs, text, { type: 'text/n3' }), text)
})

test('a second document goes into a store that has something already', () => {
  let compared = 0
  const total = rounds(300)
  for (let i = 0; i < total; i++) {
    const texts = [0, 1, 2].map(n => turtle(new Random(3 * i + n)))
    if (i % 2) texts[2] = texts[0] // Reading a document again changes nothing.
    // rdflib.js can give the same name to different nodes; see below.
    const [first, ...others] = texts.map(text => {
      const kb = theirs.graph()
      theirs.parse(text, kb, DOC, 'text/turtle')
      return new Set(kb.statements.flatMap(st => [st.subject.value, st.object.value]).filter(value => value?.startsWith('_g_L')))
    })
    if (others.some((names, n) => texts[n + 1] !== texts[0] && [...names].some(name => first.has(name) || (n && others[0].has(name))))) continue
    compared++
    const [a, b] = [ours, theirs].map(library => {
      const kb = library.graph()
      // The third one goes into the document of the first.
      return texts.map((text, n) => read(library, text, { kb, doc: DOC + n % 2 }))
    })
    assert.deepEqual(a, b, texts.join('\n----\n'))
  }
  assert.ok(compared > total / 2)
})

test('a store with special features, a term factory or callbacks gives the same', () => {
  const text = `@prefix : <http://e.org/>. @prefix owl: <http://www.w3.org/2002/07/owl#>.
    :p a owl:InverseFunctionalProperty . :a :p :x ; :q 1 . :b :p :x ; :q 2 . :a owl:sameAs :c . :c a :T, :U . :l :q (1 2) .`
  const makers = [
    $rdf => $rdf.graph(['sameAs', 'InverseFunctionalProperty', 'FunctionalProperty']),
    $rdf => $rdf.graph([]),
    $rdf => $rdf.graph(undefined, { rdfFactory: $rdf.CanonicalDataFactory }),
    $rdf => $rdf.graph(undefined, {
      rdfFactory: { ...$rdf.DataFactory, id: term => 'my ' + term, supports: { ...$rdf.DataFactory.supports } }
    }),
    $rdf => {
      const kb = $rdf.graph()
      kb.newPropertyAction($rdf.sym('http://e.org/q'), (store, s, p, o, why) => { store.add(o, $rdf.sym('http://e.org/seen'), s, why) })
      return kb
    },
    $rdf => {
      const kb = $rdf.graph()
      const seen = []
      kb.typeCallback = (...args) => { seen.push(args.map(String).join()) }
      kb.predicateCallback = (store, p) => { seen.push(String(p)) }
      kb.namespaces.seen = seen
      return kb
    }
  ]
  makers.forEach((make, i) => {
    assert.deepEqual(read(ours, text, { kb: make(ours) }), read(theirs, text, { kb: make(theirs) }), `store ${i}`)
  })
})

test('what rdflib.js gets wrong is read as Turtle says', () => {
  const objects = text => {
    const kb = ours.graph()
    ours.parse('@prefix : <http://e.org/> . :a :p ' + text + ' .', kb, DOC, 'text/turtle')
    return kb.statements.map(st => say(st.object))
  }
  const typed = (value, type) => JSON.stringify(value) + '@^^http://www.w3.org/2001/XMLSchema#' + type
  assert.deepEqual(objects('1E3'), [typed('1000', 'double')]) // 1 in rdflib.js
  assert.deepEqual(objects('12345678901234567890'), [typed('12345678901234567890', 'integer')]) // …567000
  assert.deepEqual(objects('0.12345678901234567890'), [typed('0.1234567890123456789', 'decimal')])
  assert.deepEqual(objects('"\\U0001F600"'), [typed('\u{1F600}', 'string')]) // empty
  assert.deepEqual(objects('"""a\r\nb"""'), [typed('a\r\nb', 'string')]) // without the \r
  assert.deepEqual(objects("'x', '''it's'''"), [typed('x', 'string'), typed("it's", 'string')]) // an error
  assert.deepEqual(objects(':b;; :q :c'), ['NamedNode http://e.org/b', 'NamedNode http://e.org/c']) // an error
  assert.deepEqual(objects('(true)'), ['(' + typed('1', 'boolean') + ') open']) // two times undefined
  assert.deepEqual(objects('(:b:c)'), ['(NamedNode http://e.org/b:c) open']) // two elements
})

test('a [] is another node in each document, and the same one when a document is read again', () => {
  const kb = ours.graph()
  const load = n => ours.parse(`<#a> <#p> [ <#q> ${n % 2} ] .`, kb, DOC + n % 2, 'text/turtle')
  load(0)
  load(1)
  const nodes = () => new Set(kb.statements.filter(st => st.subject.termType === 'BlankNode').map(st => st.subject.value))
  assert.equal(nodes().size, 2) // 1 in rdflib.js
  load(1)
  load(0)
  assert.equal(nodes().size, 2)
  assert.equal(kb.statements.length, 4)
  ours.parse('<#a> <#p> [ <#q> 2 ] .', kb, DOC + 0, 'text/turtle') // the same place of the same document
  assert.equal(nodes().size, 3)
})

test('N-Quads arrive in the callback', async () => {
  const text = '<http://e.org/a> <http://e.org/p> "x"@en <http://e.org/g> .\n_:b <http://e.org/p> <http://e.org/a> .\n'
  const load = library => new Promise((resolve, reject) => {
    const kb = library.graph()
    library.parse(text, kb, DOC, 'application/n-quads', error => error ? reject(error) : resolve(sayStore(kb).statements.map(line => line.replace(/_:b\d+_|b\d+_/g, ''))))
  })
  assert.deepEqual(await load(ours), await load(theirs))
  await assert.rejects(new Promise((resolve, reject) =>
    ours.parse('nonsense', ours.graph(), DOC, 'application/n-quads', error => error ? reject(error) : resolve())))
})

test('RDF/XML and JSON-LD that rdflib.js reads wrongly', async () => {
  const lines = (text, type) => new Promise((resolve, reject) => {
    const kb = ours.graph()
    ours.parse(text, kb, 'http://e.org/', type, error => error
      ? reject(error)
      : resolve(kb.statements.map(({ subject, predicate, object, graph }) => [subject, predicate, object, graph].map(x =>
        x.termType === 'BlankNode' ? '_' : String(x).replace(/http:\/\/e.org\/|^<http.*#/g, '')).join(' '))))
  })
  const xml = properties => lines(`<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://e.org/">
    <rdf:Description rdf:about="s">${properties}</rdf:Description></rdf:RDF>`, 'application/rdf+xml')
  assert.deepEqual(await xml('<p rdf:parseType="Resource"> </p>'), ['<s> <p> _ <>'])
  assert.deepEqual(await xml('<p rdf:parseType="Collection">\n</p>'), ['<s> <p> () <>'])
  assert.deepEqual(await xml('<p rdf:resource="o"> </p>'), ['<s> <p> <o> <>'])
  assert.deepEqual(await xml(' '), [])
  assert.deepEqual(await xml('<p> </p>'), ['<s> <p>   <>'])
  assert.deepEqual(await xml('<p rdf:parseType="Resource"><q>1</q></p><r>2</r>'), ['<s> <p> _ <>', '_ <q> 1 <>', '<s> <r> 2 <>'])
  assert.deepEqual(await xml('<p rdf:parseType="Collection"/><r>2</r>'), ['<s> <p> () <>', '<s> <r> 2 <>'])
  // This is no RDF/XML, and stays as it is.
  assert.deepEqual(await xml('word'), ['<s> value> word <>'])
  assert.deepEqual(await xml('<p rdf:resource="o">word</p>'), ['<s> <p> <o> <>', '<o> value> word <>'])
  const json = document => lines(JSON.stringify(document), 'application/ld+json')
  assert.deepEqual(await json({ '@id': 'g', '@graph': [{ '@id': 's', 'http://e.org/p': 'a' }], 'http://e.org/q': 'b' }),
    ['<g> <q> b <>', '<s> <p> a <g>'])
  assert.deepEqual(await json({ '@id': 's', '@type': '_:c' }), ['<s> type> _ <>'])
})
