/**
 * Queries as rdflib.js answers them, without the work around it.
 *
 * The callbacks come in the same order with the same bindings. rdflib.js makes a store for each
 * step of each solution, copies all bindings at each step, and puts messages together that
 * nobody reads.
 *
 * Queries that follow links, and stores in which one term can stand for another, take the way of
 * rdflib.js.
 */
import { indexedFormulaQuery as original, Query } from './query-rdflib'
import { defaultGraphURI } from './utils/default-graph-uri'
import { idOf, plain, same } from './terms'

export { Query }

export function indexedFormulaQuery (myQuery, callback, fetcher, onDone) {
  const start = () => new Search(this, callback, onDone).run(myQuery.pat)
  if (fetcher || !plain(this) || !simple(myQuery.pat)) return original.apply(this, arguments)
  if (myQuery.sync) start()
  else setTimeout(start, 0)
}

/** Whether the pattern and its optional parts only have terms that are compared as a whole. */
function simple (pattern) {
  for (const st of pattern.statements) {
    for (const term of [st.subject, st.predicate, st.object, st.graph]) {
      if (term.termType === 'Collection' || term.termType === 'Graph') return false
    }
  }
  return pattern.optional.every(simple)
}

class Search {
  constructor (kb, callback, onDone) {
    this.kb = kb
    this.callback = callback
    this.onDone = onDone
    /** The place of each variable in `values`, by its name as in the bindings. */
    this.places = new Map()
    this.names = []
    /** What each variable stands for at the moment. */
    this.values = []
    /** The places of the variables that have got a value, in this order. */
    this.trail = []
    this.lines = new Map()
  }

  run (pattern) {
    this.initial = pattern.initBindings
    for (const name in this.initial) {
      if (Object.prototype.hasOwnProperty.call(this.initial, name)) this.values[this.place(name)] = this.initial[name]
    }
    this.match(pattern, pattern.statements, {
      count: 1,
      found: bindings => this.callback(bindings),
      done: () => { if (this.onDone !== undefined) this.onDone() }
    })
  }

  place (name) {
    let place = this.places.get(name)
    if (place === undefined) {
      place = this.names.length
      this.places.set(name, place)
      this.names.push(name)
      this.values.push(undefined)
    }
    return place
  }

  /** What there is to know about a statement of the pattern, whatever the bindings are. */
  line (st) {
    let line = this.lines.get(st)
    if (line === undefined) {
      const terms = [st.subject, st.predicate, st.object, st.graph]
      line = {
        terms,
        // Also IRIs, because a query can start with something else in the place of one.
        places: terms.map(term => term.termType === 'Literal' ? -1 : this.place(String(term))),
        // The default graph in a pattern means any graph.
        any: terms.map(term => term.uri === defaultGraphURI)
      }
      this.lines.set(st, line)
    }
    return line
  }

  /** The bindings as an object: the last ones first, as rdflib.js has them. */
  bindings () {
    const { trail, names, values, initial } = this
    if (trail.length === 0) return initial
    const bindings = []
    for (let i = trail.length - 1; i >= 0; i--) bindings[names[trail[i]]] = values[trail[i]]
    for (const name in initial) {
      if (Object.prototype.hasOwnProperty.call(initial, name)) bindings[name] = initial[name]
    }
    return bindings
  }

  /** Find what fits the statements that are left of a pattern. */
  match (pattern, statements, branch) {
    if (statements.length > 0) return this.step(pattern, statements, branch)
    const bindings = this.bindings()
    if (pattern.optional.length === 0) {
      branch.found(bindings)
    } else {
      const branches = pattern.optional.map(() => ({ count: 1, results: [], finished: false }))
      const combine = (b, all) => {
        if (b < 0) return this.callback(all)
        for (const result of branches[b].results) combine(b - 1, { ...all, ...result })
      }
      for (const optional of branches) {
        optional.found = found => optional.results.push(found)
        optional.done = () => {
          if (optional.results.length === 0) optional.results.push({})
          optional.finished = true
          if (branches.every(({ finished }) => finished)) combine(branches.length - 1, bindings)
        }
      }
      branches.forEach((optional, b) => this.match(pattern.optional[b], pattern.optional[b].statements, optional))
    }
    branch.count--
  }

  step (pattern, statements, branch) {
    const { values, trail } = this
    for (const st of statements) this.prepare(st)
    if (statements.length > 1) statements.sort((a, b) => a.nvars - b.nvars || a.index.length - b.index.length)
    const { index } = statements[0]
    const { terms, places, any } = this.line(statements[0])
    const rest = statements.slice(1)
    const constraints = pattern.constraints
    const before = trail.length
    for (let c = 0, n = index.length; c < n; c++) {
      const st = index[c]
      let fits = true
      for (let i = 0; i < 4 && fits; i++) {
        const other = i === 0 ? st.subject : i === 1 ? st.predicate : i === 2 ? st.object : st.graph
        const value = places[i] < 0 ? terms[i] : values[places[i]]
        if (value !== undefined) {
          fits = same(value, other) || value.uri === defaultGraphURI
        } else if (terms[i].isVar) {
          values[places[i]] = other
          trail.push(places[i])
        } else {
          fits = any[i] || same(terms[i], other)
        }
      }
      if (fits && this.satisfied(constraints, before)) {
        branch.count++
        this.match(pattern, rest, branch)
      }
      while (trail.length > before) values[trail.pop()] = undefined
    }
    branch.count--
    if (branch.count === 0) branch.done()
  }

  /** Set how many variables are open in a statement and which list to search for it. */
  prepare (item) {
    const { terms, places, any } = this.line(item)
    const { index: indexes, statements } = this.kb
    item.nvars = 0
    item.index = null
    for (let i = 0; i < 4; i++) {
      if (any[i]) continue
      let term = places[i] < 0 ? undefined : this.values[places[i]]
      if (term === undefined) {
        term = terms[i]
        if (term.isVar) {
          item.nvars++
          continue
        }
      }
      const list = indexes[i][idOf(term)]
      if (!list) {
        item.index = []
        return
      }
      if (item.index === null || item.index.length > list.length) item.index = list
    }
    if (item.index === null) item.index = statements
  }

  /** Whether the new bindings pass the tests of the query. */
  satisfied (constraints, before) {
    let result = true
    for (let i = this.trail.length - 1; i >= before; i--) {
      const place = this.trail[i]
      const constraint = constraints[this.names[place]]
      if (constraint && constraint.test && !constraint.test(this.values[place])) result = false
    }
    return result
  }
}
