import assert from 'node:assert/strict'
import test from 'node:test'
import { DOCUMENTS, LINKS, ours, Random, rounds, say, statement, SUBJECTS, Terms, theirs, VALUES } from './random.mjs'

/** A random query, as descriptions of its terms. */
function randomQuery (random) {
  const name = () => 'var ' + random.of(['a', 'b', 'c', 'd'])
  const pattern = () => Array.from({ length: random.below(4) }, () => [
    random.chance(70) ? name() : random.of(SUBJECTS),
    random.chance(15) ? name() : random.of(LINKS),
    random.chance(70) ? name() : random.of(VALUES),
    random.chance(10) ? name() : random.chance(10) ? random.of(DOCUMENTS) : undefined
  ])
  const first = pattern()
  if (first.length === 0 && random.chance(80)) first.push([name(), random.of(LINKS), name(), undefined])
  return {
    pattern: first,
    optional: random.chance(30) ? [pattern(), pattern()].slice(random.below(2)) : [],
    constraint: random.chance(20) ? [name(), random.of(['NamedNode', 'Literal'])] : undefined,
    initial: random.chance(20) ? [name(), random.of(SUBJECTS)] : undefined
  }
}

/** All that the callbacks of a query tell, in their order. */
function run (library, kb, query, { sync = true, fetcher } = {}) {
  const terms = new Terms(library)
  const fill = (target, pattern) => {
    for (const [s, p, o, g] of pattern) target.add(terms.term(s), terms.term(p), terms.term(o), g && terms.term(g))
  }
  const q = new library.Query('test')
  fill(q.pat, query.pattern)
  for (const pattern of query.optional) {
    const part = library.graph()
    fill(part, pattern)
    q.pat.optional.push(part)
  }
  const told = []
  if (query.constraint) {
    const [name, type] = query.constraint
    q.pat.constraints['?' + name.slice(4)] = { test: term => { told.push('test ' + say(term)); return term.termType === type } }
  }
  if (query.initial) q.pat.initBindings['?' + query.initial[0].slice(4)] = terms.term(query.initial[1])
  q.sync = sync
  return new Promise(resolve => {
    const end = () => resolve({ told, left: q.pat.statements.map(st => [st.subject, st.predicate, st.object].map(String)) })
    kb.query(q, bindings => {
      told.push([Array.isArray(bindings), ...Object.keys(bindings).map(name => name + ' ' + say(bindings[name]))])
      if (told.length > 5000) throw new Error('enough')
    }, fetcher, () => { told.push('done'); if (!sync) end() })
    if (sync) end()
  }).catch(error => error.message)
}

function filled (library, random) {
  const kb = library.graph()
  const terms = new Terms(library)
  for (let i = 10 + random.below(50); i > 0; i--) kb.add(...statement(random).map(what => terms.term(what)))
  return kb
}

test('random queries give the same bindings in the same order', async () => {
  let found = 0
  for (let i = 0; i < rounds(1500); i++) {
    const [a, b] = [ours, theirs].map(library => {
      const random = new Random(i)
      return [library, filled(library, random), randomQuery(random)]
    })
    const [x, y] = [await run(...a), await run(...b)]
    assert.deepEqual(x, y, `query ${i}: ${JSON.stringify(a[2])}`)
    found += x.told?.length > 1 ? 1 : 0
  }
  assert.ok(found > 100, `${found} queries with an answer`)
})

test('a query that gives up the thread gives the same', async () => {
  for (let i = 0; i < 40; i++) {
    const [x, y] = await Promise.all([ours, theirs].map(library => {
      const random = new Random(i)
      const kb = filled(library, random)
      const query = randomQuery(random)
      // Without a first part, or with an empty optional one, a query never says that it is done.
      if (!query.pattern.length) return null
      return run(library, kb, { ...query, optional: [] }, { sync: false })
    }))
    assert.deepEqual(x, y)
  }
})

test('a query that follows links, and one with terms that stand for each other', async () => {
  const query = { pattern: [['var a', LINKS[0], 'var b', undefined], ['var b', LINKS[1], 'var c', undefined]], optional: [] }
  const [x, y] = await Promise.all([ours, theirs].map(library => {
    const kb = library.graph()
    const [a, b, c] = ['a', 'b', 'c'].map(name => library.sym('http://example.org/' + name))
    const [p, q] = LINKS.map(link => new Terms(library).term(link))
    kb.add(a, p, b, a)
    kb.add(c, q, c, a)
    const asked = []
    const fetcher = {
      getState: uri => { asked.push(uri); return asked.length > 1 ? 'fetched' : 'unrequested' },
      nowOrWhenFetched: (uri, options, callback) => { kb.add(b, q, c, b); callback(true) }
    }
    return run(library, kb, query, { fetcher }).then(result => ({ result, asked }))
  }))
  assert.deepEqual(x, y)
  assert.ok(x.asked.length > 0)

  const [same, too] = await Promise.all([ours, theirs].map(library => {
    const kb = library.graph()
    const [a, b, c] = ['a', 'b', 'c'].map(name => library.sym('http://example.org/' + name))
    const [p, q] = LINKS.map(link => new Terms(library).term(link))
    kb.add(a, p, b, a)
    kb.add(c, q, a, a)
    kb.add(b, library.sym('http://www.w3.org/2002/07/owl#sameAs'), c, a)
    return run(library, kb, query)
  }))
  assert.deepEqual(same, too)
})

test('a SPARQL query gives the same', () => {
  const text = `PREFIX e: <http://example.org/> SELECT ?s ?o WHERE { ?s e:p ?o . ?o e:q ?x }`
  const [x, y] = [ours, theirs].map(library => {
    const kb = library.graph()
    library.parse('@prefix e: <http://example.org/>. e:a e:p e:b, "x" . e:b e:q 1, 2 . e:c e:p e:a .', kb, 'http://example.org/doc', 'text/turtle')
    const query = library.SPARQLToQuery(text, false, kb)
    return kb.querySync(query).map(bindings => Object.keys(bindings).map(name => name + ' ' + say(bindings[name])))
  })
  assert.deepEqual(x, y)
  assert.ok(x.length > 0)
})
