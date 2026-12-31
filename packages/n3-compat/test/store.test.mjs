// The same random operations on stores of N3.js and of this package give the same results in the
// same order.
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { ours, random, theirs } from './random.mjs'

const libraries = [theirs, ours]
const key = quad => [quad.subject, quad.predicate, quad.object, quad.graph].map(term =>
  term.termType === 'Quad' ? `<<${key(term)}>>` : `${term.termType} ${term.value} ${term.language ?? ''}`).join(' | ')
const keys = quads => Array.from(quads, key)
const values = terms => terms.map(term => `${term.termType} ${term.value}`)

function vocabulary ({ DataFactory: { namedNode, blankNode, literal, quad, defaultGraph } }, size) {
  const list = (length, make) => Array.from({ length }, (_, i) => make(i))
  const subjects = list(size, i => i % 5 === 4 ? blankNode(`b${i}`) : namedNode(i % 11 === 7 ? `_x${i}` : `s${i}`))
  return [
    subjects,
    list(Math.max(2, size / 4), i => namedNode(`p${i}`)),
    list(size, i => {
      if (i % 4 === 0) return literal(`l${i}`, i % 8 ? 'en' : undefined)
      if (i % 9 === 5) return quad(namedNode(`s${i % 3}`), namedNode('p0'), literal('l0'))
      return i % 4 === 1 ? subjects[i] : namedNode(`o${i}`)
    }),
    [defaultGraph(), ...list(4, i => namedNode(`g${i}`))]
  ]
}

function compare (seed, steps) {
  const { below, chance, pick } = random(seed)
  const size = pick([2, 4, 12, 60])
  const words = libraries.map(library => vocabulary(library, size))
  const indexes = libraries.map(({ EntityIndex }) => new EntityIndex())
  const stores = [libraries.map(({ Store }, i) => new Store([], { entityIndex: indexes[i] }))]
  const views = []
  const iterators = []
  const adding = below(100) / 100
  const log = []

  // `act` gets the store, a quad, a pattern and which library it is
  const both = (name, act) => {
    const pair = pick(stores)
    const places = words[0].map(terms => below(terms.length))
    const open = below(16)
    const [expected, actual] = pair.map((store, i) => {
      const quad = places.map((place, at) => words[i][at][place])
      try {
        return act(store, quad, quad.map((term, at) => open >> at & 1 ? null : term), i)
      } catch (error) {
        return error.message
      }
    })
    log.push(name)
    assert.deepEqual(actual, expected, `seed ${seed}: ${log.slice(-20).join(', ')}`)
  }
  const read = (name, list, act) => {
    if (list.length === 0) return
    const chosen = pick(list)
    both(name, (store, quad, pattern, i) => act(chosen[i]))
  }

  const operations = {
    getQuads: () => both('getQuads', (store, quad, pattern) => keys(store.getQuads(...pattern))),
    count: () => both('countQuads', (store, quad, pattern) => store.countQuads(...pattern)),
    has: () => both('has', (store, quad, pattern) => [store.has(...quad), store.has(...pattern), store.size]),
    subjects: () => both('getSubjects', (store, quad, [, p, o, g]) => values(store.getSubjects(p, o, g))),
    predicates: () => both('getPredicates', (store, quad, [s, , o, g]) => values(store.getPredicates(s, o, g))),
    objects: () => both('getObjects', (store, quad, [s, p, , g]) => values(store.getObjects(s, p, g))),
    graphs: () => both('getGraphs', (store, quad, [s, p, o]) => values(store.getGraphs(s, p, o))),
    deleteMatches: () => chance(0.3) &&
      both('deleteMatches', (store, quad, pattern) => store.deleteMatches(...pattern).size),
    deleteGraph: () => chance(0.3) &&
      both('deleteGraph', (store, quad) => store.deleteMatches(null, null, null, quad[3]).size),
    combine: () => {
      const other = pick(stores)
      const method = pick(['union', 'intersection', 'difference', 'addAll'])
      const results = []
      both(method, (store, quad, pattern, i) => keys(results[i] = store[method](other[i])))
      if (method !== 'addAll' && stores.length < 6) stores.push(results)
    },
    contains: () => {
      const other = pick(stores)
      both('contains', (store, quad, pattern, i) => [store.contains(other[i]), store.equals(other[i])])
    },
    replace: () => {
      if (!chance(0.2)) return
      const results = []
      const filter = chance(0.5)
      both('filter', (store, quad, pattern, i) => keys(results[i] =
        filter ? store.filter(({ subject }) => subject.value < 's3') : store.match(...pattern).filtered))
      stores[below(stores.length)] = results
    },
    match: () => {
      if (views.length === 8) return
      const matchSemantics = pick(['lazy', 'snapshot', 'forwarded'])
      const results = []
      both(`match ${matchSemantics}`, (store, quad, pattern, i) => {
        results[i] = store.match(...pattern, { matchSemantics })
      })
      views.push(Object.assign(results, { matchSemantics }))
    },
    readView: () => read('read a view', views, view => keys(view)),
    sizeOfView: () => read('size of a view', views, view => [view.size, keys(view.filtered.getQuads())]),
    iterate: () => {
      const steady = views.filter(view => view.matchSemantics !== 'lazy')
      if (steady.length > 0 && iterators.length < 5) iterators.push(pick(steady).map(view => view[Symbol.iterator]()))
    },
    next: () => read('next of an iterator', iterators, iterator => {
      const { done, value } = iterator.next()
      return done || key(value)
    })
  }
  const names = Object.keys(operations)
  for (let step = 0; step < steps; step++) {
    if (chance(0.3)) both('add or remove', (store, quad) => store[step % 100 < adding * 100 ? 'addQuad' : 'removeQuad'](...quad))
    else operations[pick(names)]()
  }
  for (const [expected, actual] of stores) assert.deepEqual(keys(actual), keys(expected), `seed ${seed}, at the end`)
}

for (const part of [0, 1, 2, 3]) {
  test(`random operations on stores, part ${part + 1}`, () => {
    for (let seed = 0; seed < 40; seed++) compare(part * 40 + seed, 800)
  })
}
