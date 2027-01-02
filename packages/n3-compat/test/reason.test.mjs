// The rule engine draws every conclusion of random rules, compared with drawing all of them from
// all the quads again and again.
//
// N3.js can't be the measure here: it misses some conclusions, for example when a rule applies to
// what it has just concluded.
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { ours, random, theirs } from './random.mjs'

const isVariable = term => term.startsWith('?')

function closure (quads, rules) {
  const known = new Map(quads.map(quad => [quad.join(' '), quad]))
  for (let size = -1; size !== known.size;) {
    size = known.size
    const all = [...known.values()]
    for (const graph of new Set(all.map(quad => quad[3]))) {
      const data = all.filter(quad => quad[3] === graph)
      for (const { premise, conclusion } of rules) {
        let bindings = [{}]
        for (const pattern of premise) {
          bindings = bindings.flatMap(binding => data.flatMap(quad => {
            const next = { ...binding }
            return pattern.every((term, i) => (isVariable(term) ? next[term] ??= quad[i] : term) === quad[i]) ? [next] : []
          }))
        }
        for (const binding of bindings) {
          for (const pattern of conclusion) {
            const quad = [...pattern.map(term => isVariable(term) ? binding[term] : term), graph]
            known.set(quad.join(' '), quad)
          }
        }
      }
    }
  }
  return [...known.keys()].sort()
}

function example ({ below, chance, pick }) {
  const list = (length, make) => Array.from({ length }, (_, i) => make(i))
  const nodes = list(2 + below(5), i => `n${i}`)
  const predicates = list(1 + below(3), i => `p${i}`).concat(chance(0.3) ? 'n0' : [])
  const variables = ['?x', '?y', '?z', '?w'].slice(0, 1 + below(4))
  const quads = list(1 + below(12), () => [pick(nodes), pick(predicates), pick(nodes), chance(0.2) ? 'g1' : ''])
  const rules = list(1 + below(3), () => {
    const premise = list(1 + below(3), () => [nodes, predicates, nodes].map((terms, i) =>
      pick(chance(i === 1 ? 0.25 : 0.7) ? variables : terms)))
    const bound = premise.flat().filter(isVariable)
    const conclusion = list(1 + below(2), () => [nodes, predicates, nodes].map((terms, i) =>
      pick(bound.length > 0 && chance(i === 1 ? 0.2 : 0.75) ? bound : terms)))
    return { premise, conclusion }
  })
  return { quads, rules }
}

function reason ({ Store, Reasoner, DataFactory: { namedNode, variable, defaultGraph, quad } }, quads, rules) {
  const term = name => isVariable(name) ? variable(name.slice(1)) : name === '' ? defaultGraph() : namedNode(name)
  const pattern = names => quad(...names.map(term))
  const store = new Store(quads.map(pattern))
  new Reasoner(store).reason(rules.map(({ premise, conclusion }) =>
    ({ premise: premise.map(pattern), conclusion: conclusion.map(pattern) })))
  const found = store.getQuads().map(({ subject, predicate, object, graph }) =>
    [subject, predicate, object, graph].map(({ value }) => value).join(' '))
  assert.equal(found.length, store.size)
  return found.sort()
}

for (const seed of [1, 2, 3, 4]) {
  test(`random rules, seed ${seed}`, () => {
    const source = random(seed)
    for (let i = 0; i < 2000; i++) {
      const { quads, rules } = example(source)
      const expected = closure(quads, rules)
      assert.deepEqual(reason(ours, quads, rules), expected, JSON.stringify({ quads, rules }))
    }
  })
}

test('a store of another copy of N3.js', () => {
  const { DataFactory: { namedNode, variable, quad }, Reasoner } = ours
  const store = new theirs.Store()
  store.addQuad(namedNode('a'), namedNode('p'), namedNode('b'))
  new Reasoner(store).reason([{
    premise: [quad(variable('x'), namedNode('p'), variable('y'))],
    conclusion: [quad(variable('y'), namedNode('p'), variable('x'))]
  }])
  assert.equal(store.size, 2)
})
