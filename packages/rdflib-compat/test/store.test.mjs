import assert from 'node:assert/strict'
import test from 'node:test'
import { DOCUMENTS, LINKS, ours, Random, rounds, say, sayStatement, sayStore, statement, SUBJECTS, Terms, theirs, VALUES } from './random.mjs'

const message = error => error.message.split('\n')[0].slice(0, 80)

/** The same steps on a store of each library. Each step tells what it gives. */
class Pair {
  constructor (make) {
    this.sides = [ours, theirs].map(library => ({ library, terms: new Terms(library), kb: make(library), calls: [] }))
  }

  step (what, run) {
    const [a, b] = this.sides.map(side => {
      let result
      try {
        result = run(side)
      } catch (error) {
        result = 'error: ' + message(error)
      }
      return { result, calls: side.calls, ...sayStore(side.kb) }
    })
    assert.deepEqual(a, b, what)
  }
}

const some = (random, list) => random.chance(50) ? random.of(list) : undefined
const at = (terms, what) => what === undefined ? undefined : terms.term(what)

/** One random change or question. */
function randomStep (random) {
  const st = statement(random)
  const pattern = [some(random, SUBJECTS), some(random, LINKS), some(random, VALUES), some(random, DOCUMENTS)]
  const several = Array.from({ length: random.below(14) }, () => statement(random, false))
  const pick = random.below(1000)
  const kind = random.below(100)
  const terms = (side, list) => list.map(what => at(side.terms, what))
  const quads = side => several.map(parts => new side.library.Statement(...terms(side, parts)))
  if (kind < 45) return ['add ' + st, side => say(side.kb.add(...terms(side, st))?.object)]
  if (kind < 50) return ['add several ' + several.join('\n'), side => { side.kb.add(quads(side)) }]
  if (kind < 60) return ['match ' + pattern, side => side.kb.statementsMatching(...terms(side, pattern)).map(sayStatement)]
  if (kind < 63) return ['match one ' + pattern, side => side.kb.statementsMatching(...terms(side, pattern), true).map(sayStatement)]
  if (kind < 68) return ['holds ' + st, side => side.kb.holds(...terms(side, st))]
  if (kind < 72) {
    return ['any ' + pattern, ({ kb, ...side }) => {
      const [s, p, o, g] = terms(side, pattern)
      return [say(kb.any(s, p, undefined, g)), say(kb.any(undefined, p, o)), kb.each(s, p, undefined, g).map(say), kb.each(undefined, p, o, g).map(say)]
    }]
  }
  if (kind < 77) return ['remove statement ' + pick, ({ kb }) => { if (kb.statements.length) kb.removeStatement(kb.statements[pick % kb.statements.length]) }]
  if (kind < 80) return ['remove ' + st, side => { side.kb.remove(new side.library.Statement(...terms(side, st))) }]
  if (kind < 83) return ['remove several ' + several.join('\n'), side => { side.kb.remove(quads(side)) }]
  if (kind < 87) {
    return ['remove some of its own ' + pick, ({ kb }) => {
      const step = 1 + pick % 5
      kb.remove(kb.statements.filter((_, i) => i % step === 0).slice(0, 5 + pick % 30))
    }]
  }
  if (kind < 90) return ['remove what matches ' + pattern, side => { side.kb.removeMatches(...terms(side, pattern)) }]
  if (kind < 92) return ['remove many ' + pattern, side => { side.kb.removeMany(...terms(side, pattern), pick % 3 ? undefined : 9) }]
  if (kind < 94) return ['remove statements ' + pattern, side => { side.kb.removeStatements(side.kb.statementsMatching(...terms(side, pattern)).slice()) }]
  if (kind < 97) {
    const document = random.of(DOCUMENTS)
    return ['remove document ' + document, side => { side.kb.removeDocument(at(side.terms, document)) }]
  }
  return ['say ' + pattern, ({ kb, ...side }) => {
    const [s, , o] = terms(side, pattern)
    return [s && kb.whether(s), o && kb.id(o), kb.length, s && kb.connectedStatements(s).map(sayStatement)]
  }]
}

const stores = {
  'the usual store': $rdf => $rdf.graph(),
  'a store without features': $rdf => $rdf.graph([]),
  'the factory with lists': $rdf => $rdf.graph(undefined, { rdfFactory: $rdf.DataFactory }),
  'the plain factory': $rdf => $rdf.graph(undefined, { rdfFactory: $rdf.CanonicalDataFactory }),
  'a factory with ids of its own': $rdf => $rdf.graph(undefined, {
    rdfFactory: { ...$rdf.DataFactory, id: term => 'my ' + $rdf.DataFactory.id(term), supports: { ...$rdf.DataFactory.supports } }
  })
}

for (const [name, make] of Object.entries(stores)) {
  test(`random changes and questions give the same: ${name}`, () => {
    for (let i = 0; i < rounds(60); i++) {
      const random = new Random(i)
      const pair = new Pair(make)
      if (random.chance(30)) {
        for (const { kb, calls } of pair.sides) {
          kb.addDataCallback(st => calls.push('added ' + sayStatement(st) + kb.statements.length))
          kb.addDataRemovalCallback(st => calls.push('removed ' + sayStatement(st) + kb.statements.length))
        }
      }
      const steps = []
      for (let n = 0; n < 60; n++) {
        const [what, run] = randomStep(random)
        steps.push(what)
        pair.step(`store ${i}, after\n${steps.slice(-5).join('\n')}`, run)
      }
    }
  })
}

test('terms that stand for each other', () => {
  const OWL = 'http://www.w3.org/2002/07/owl#'
  for (let i = 0; i < rounds(60); i++) {
    const random = new Random(i)
    const pair = new Pair($rdf => $rdf.graph(['sameAs', 'InverseFunctionalProperty', 'FunctionalProperty']))
    pair.step('kinds', ({ library: $rdf, kb }) => {
      kb.add($rdf.sym('http://example.org/p'), $rdf.sym('http://www.w3.org/1999/02/22-rdf-syntax-ns#type'), $rdf.sym(OWL + 'InverseFunctionalProperty'))
      kb.add($rdf.sym('http://example.org/q'), $rdf.sym('http://www.w3.org/1999/02/22-rdf-syntax-ns#type'), $rdf.sym(OWL + 'FunctionalProperty'))
    })
    const steps = []
    for (let n = 0; n < 30; n++) {
      const [a, b] = [random.of(SUBJECTS), random.of(SUBJECTS)]
      const [what, run] = random.chance(15)
        ? [`${a} = ${b}`, side => { side.kb.add(at(side.terms, a), side.library.sym(OWL + 'sameAs'), at(side.terms, b)) }]
        : randomStep(random)
      steps.push(what)
      pair.step(`store ${i}, after\n${steps.join('\n')}`, run)
    }
  }
})

test('what is no term gives the same error, or is made one', () => {
  const pair = new Pair($rdf => $rdf.graph())
  const values = $rdf => [undefined, null, 'text', 5, 1.5, true, new Date(0), {}, [], ['x', 1], $rdf.sym('http://e.org/x'), $rdf.lit('x'),
    { termType: 'NamedNode', value: 'http://e.org/plain' }, { termType: 'Literal', value: 'plain', language: '', datatype: $rdf.sym('http://e.org/t') },
    $rdf.defaultGraph ? $rdf.defaultGraph() : undefined, $rdf.variable('v'), $rdf.graph()]
  const length = values(ours).length
  for (let i = 0; i < 4; i++) {
    for (let v = 0; v < length; v++) {
      const terms = $rdf => {
        const all = [$rdf.sym('http://e.org/s'), $rdf.sym('http://e.org/p'), $rdf.sym('http://e.org/o'), $rdf.sym('http://e.org/g')]
        all[i] = values($rdf)[v]
        return all
      }
      pair.step(`add with value ${v} as part ${i}`, ({ library, kb }) => say(kb.add(...terms(library))?.object))
      pair.step(`match with value ${v} as part ${i}`, ({ library, kb }) => kb.statementsMatching(...terms(library)).length)
    }
  }
})

test('a statement that is removed twice in one go, or is not there, gives the same', () => {
  for (const twice of [true, false]) {
    const pair = new Pair($rdf => $rdf.graph())
    const quads = ({ library: $rdf }) => Array.from({ length: 12 }, (_, i) => new $rdf.Statement($rdf.sym(SUBJECTS[0].slice(4)), $rdf.sym(LINKS[0].slice(4)), $rdf.lit('' + i), $rdf.sym('http://e.org/g')))
    pair.step('add', side => { side.kb.add(quads(side)) })
    pair.step('remove', side => {
      const list = quads(side)
      if (twice) list[9] = list[2]
      else list[9].object = side.library.lit('other')
      side.kb.remove(list) // which removes what comes before it, and throws
    })
  }
})

test('removing many statements goes over the store once', () => {
  const kb = ours.graph()
  const text = Array.from({ length: 20000 }, (_, i) => `<#s${i % 500}> <#p${i % 7}> ${i} .`).join('\n')
  ours.parse(text, kb, 'http://e.org/d', 'text/turtle')
  let read = 0
  kb.statements = new Proxy(kb.statements, {
    get (target, key) {
      if (typeof key === 'string' && key >= '0' && key <= '9:') read++
      return Reflect.get(target, key)
    }
  })
  kb.removeDocument(ours.sym('http://e.org/d'))
  assert.equal(kb.statements.length, 0)
  assert.ok(read < 100000, `${read} reads of 20000 statements`)
})
