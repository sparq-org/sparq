/**
 * The store of rdflib.js, with other bodies for the methods that do the work.
 *
 * What they do is the same: the same statements in the same public arrays and indexes, the same
 * order, the same callbacks at the same moments, and the same errors. What is gone is the work
 * around it. rdflib.js makes four new terms and puts four strings together for each search, and
 * goes over the store once for each statement it removes.
 *
 * `sameAs` and custom term factories change what counts as equal. Stores that use them take the
 * methods of rdflib.js.
 */
import IndexedFormula, { defaultGraphURI } from './store-rdflib'
import Node from './node'
import Statement from './statement'
import { RDFArrayRemove } from './utils-js'
import { isGraph, isRDFlibObject, isRDFlibPredicate, isRDFlibSubject, isStore } from './utils/terms'
import { idOf, plain, same, usualIds } from './terms'
import { wake } from './engine'

export { defaultGraphURI }
export default IndexedFormula

type Store = any

const store: Store = IndexedFormula.prototype
const { removeStatement } = store
const original = {
  add: store.add,
  id: store.id,
  initPropertyActions: store.initPropertyActions,
  remove: store.remove,
  removeStatements: store.removeStatements,
  statementsMatching: store.statementsMatching
}

/** The parts of a statement, in the order of `store.index`. */
const PARTS = ['subject', 'predicate', 'object', 'graph'] as const

/** From this many statements on, the arrays are gone over once for all of them. */
const MANY = 8

/** `kb.canon(term)`, which only for some terms is another object that says the same. */
function clean (kb: Store, term: any): any {
  switch (term.termType) {
    case 'NamedNode':
    case 'Literal':
    case 'Collection':
    case 'DefaultGraph':
      return term
    case 'BlankNode':
      if (typeof term.value === 'string' && !term.value.includes('#')) return term
  }
  return kb.canon(term)
}

store.initPropertyActions = function (features: any) {
  wake()
  return original.initPropertyActions.call(this, features)
}

store.id = function (term: any) {
  return usualIds(this.rdfFactory) ? idOf(term) : original.id.call(this, term)
}

store.add = function (subj: any, pred: any, obj: any, why: any) {
  if (arguments.length === 1 || !plain(this)) return original.add.apply(this, arguments)
  if (!why) {
    why = this.fetcher ? this.fetcher.appNode : this.rdfFactory.defaultGraph()
  }
  if (typeof subj === 'string') subj = this.rdfFactory.namedNode(subj)
  pred = Node.fromValue(pred)
  obj = Node.fromValue(obj)
  why = Node.fromValue(why)
  if (!isRDFlibSubject(subj) || !isRDFlibPredicate(pred) || !isRDFlibObject(obj) || !isGraph(why)) {
    return original.add.call(this, subj, pred, obj, why) // which says what is wrong
  }
  const terms = [clean(this, subj), clean(this, pred), clean(this, obj), clean(this, why)]
  const predicate = idOf(terms[1])
  if (this.predicateCallback || hasActions(this, predicate, obj)) return original.add.call(this, subj, pred, obj, why)

  const ids = [idOf(terms[0]), predicate, idOf(terms[2]), idOf(terms[3])]
  const lists: Array<Statement[] | undefined> = [
    this.subjectIndex[ids[0]], this.predicateIndex[ids[1]], this.objectIndex[ids[2]], this.whyIndex[ids[3]]
  ]
  if (search(lists, terms, true).length !== 0) return null

  const statement = this.rdfFactory.quad(subj, pred, obj, why)
  for (let i = 0; i < 4; i++) {
    const list = lists[i]
    if (list) list.push(statement)
    else this.index[i][ids[i]] = [statement]
  }
  this.statements.push(statement)
  for (const callback of this.dataCallbacks) callback(statement)
  return statement
}

/** Whether something is to be done before a statement with this predicate and object is added. */
function hasActions (kb: Store, predicate: string, obj: any): boolean {
  const actions = kb.propertyActions[predicate]
  if (!actions || actions.length === 0) return false
  return !isTypeAction(actions) || !!kb.typeCallback || !!kb.classActions[idOf(obj)]
}

/** Every store has this one for `rdf:type`. Without `classActions` it finds nothing to do. */
function isTypeAction (actions: Function[]): boolean {
  return actions.length === 1 && actions[0] === IndexedFormula.handleRDFType
}

/**
 * Add statements that aren't in the store yet and that no two of are equal, as `add` does it.
 * Gives `false`, and does nothing, if the store needs `add` itself for them.
 *
 * @param terms - The terms of the statements
 * @param rows - Subject, predicate and object of each statement, as places in `terms`
 * @param why - The document of all of them
 */
export function addTogether (kb: Store, terms: any[], rows: Uint32Array, why: any): boolean {
  if (!(kb instanceof IndexedFormula) || kb.add !== store.add || !plain(kb) || (kb as Store).predicateCallback ||
      (kb as Store).typeCallback) return false
  for (const _ in kb.classActions) return false
  for (const predicate in kb.propertyActions) {
    if (!isTypeAction(kb.propertyActions[predicate])) return false
  }
  if (rows.length === 0) return true
  const whyId = idOf(clean(kb, why))
  if (kb.whyIndex[whyId as any] && (kb.whyIndex[whyId as any] as any).length) return false

  const { statements, rdfFactory } = kb
  const { dataCallbacks } = kb as Store
  const listsOf = (index: any) => {
    const lists: any[][] = new Array(terms.length)
    return (at: number) => lists[at] || (lists[at] = index[idOf(terms[at])] || (index[idOf(terms[at])] = []))
  }
  const [subjects, predicates, objects] = [kb.subjectIndex, kb.predicateIndex, kb.objectIndex].map(listsOf)
  const document: any[] = (kb.whyIndex as any)[whyId] = []
  for (let i = 0; i < rows.length; i += 3) {
    const s = rows[i]
    const p = rows[i + 1]
    const o = rows[i + 2]
    const statement = rdfFactory.quad(terms[s], terms[p], terms[o], why)
    subjects(s).push(statement)
    predicates(p).push(statement)
    objects(o).push(statement)
    document.push(statement)
    statements.push(statement)
    for (let c = 0; c < dataCallbacks.length; c++) dataCallbacks[c](statement)
  }
  return true
}

store.statementsMatching = function (subj: any, pred: any, obj: any, why: any, justOne: any): Statement[] {
  if (!plain(this)) return original.statementsMatching.call(this, subj, pred, obj, why, justOne)
  const terms: any[] = [Node.fromValue(subj), Node.fromValue(pred), Node.fromValue(obj), Node.fromValue(why)]
  const lists: Array<Statement[] | undefined> = []
  let given = 0
  let only: Statement[] | undefined
  let missing = false
  for (let i = 0; i < 4; i++) {
    if (!terms[i]) continue
    const term = terms[i] = clean(this, terms[i])
    given++
    only = lists[i] = this.index[i][idOf(term)]
    if (!only) {
      this.canon(term) // which throws if this is no term
      missing = true
    }
  }
  if (given === 0) return this.statements
  if (missing) return []
  if (given === 1) return justOne && only!.length > 1 ? only!.slice(0, 1) : only!
  return search(lists, terms, justOne)
}

/** The statements with these terms, from the shortest of the lists in which they all stand. */
function search (lists: Array<Statement[] | undefined>, terms: any[], justOne: any): Statement[] {
  let best = -1
  for (let i = 0; i < 4; i++) {
    if (!terms[i]) continue
    const list = lists[i]
    if (!list) return []
    if (best < 0 || list.length < lists[best]!.length) best = i
  }
  const list = lists[best]!
  const [s, p, o, g] = terms
  const results: Statement[] = []
  for (let i = 0; i < list.length; i++) {
    const st: any = list[i]
    if ((best === 0 || !s || same(st.subject, s)) && (best === 2 || !o || same(st.object, o)) &&
        (best === 1 || !p || same(st.predicate, p)) && (best === 3 || !g || same(st.graph, g))) {
      results.push(st)
      if (justOne) break
    }
  }
  return results
}

store.remove = function (st: any) {
  if (st instanceof Array) {
    if (!removeTogether(this, st, true)) for (let i = 0; i < st.length; i++) this.remove(st[i])
    return this
  }
  if (isStore(st)) return this.remove((st as any).statements)
  return original.remove.call(this, st)
}

store.removeStatements = function (sts: any) {
  return removeTogether(this, sts, true) ? this : original.removeStatements.call(this, sts)
}

store.removeMany = function (subj: any, pred: any, obj: any, why: any, limit: any) {
  // `statementsMatching` can give one of the store's own arrays, so this takes a copy.
  let statements = this.statementsMatching(subj, pred, obj, why, false).slice()
  if (limit) statements = statements.slice(0, limit)
  this.remove(statements)
}

store.removeDocument = function (doc: any) {
  this.removeMetadata(doc)
  const statements = this.statementsMatching(undefined, undefined, undefined, doc).slice()
  if (!removeTogether(this, statements, false)) {
    for (let i = 0; i < statements.length; i++) this.removeStatement(statements[i])
  }
  this.removeMatches(doc, null, null)
  return this
}

/**
 * Remove many statements by going over each array once.
 *
 * With `find`, each of them stands for the first statement in the store that matches it, as in
 * `remove`, and otherwise it is one of the store's own. Gives `false`, and does nothing, where
 * the statements have to go one after the other: a callback sees the store after each of them.
 */
function removeTogether (kb: Store, statements: ReadonlyArray<any>, find: boolean): boolean {
  if (statements.length < MANY || kb.dataRemovalCallbacks.length || kb.rdfArrayRemove !== RDFArrayRemove ||
      kb.remove !== store.remove || kb.removeStatement !== removeStatement || !plain(kb)) return false
  const gone = new Set<any>()
  let wrong: any
  for (const st of statements) {
    let found = st
    if (find) {
      if (st instanceof Array || isStore(st)) return false
      const all = kb.statementsMatching(st.subject, st.predicate, st.object, st.graph)
      found = undefined
      for (let i = 0; i < all.length && found === undefined; i++) if (!gone.has(all[i])) found = all[i]
      if (found === undefined) {
        wrong = st
        break
      }
    }
    gone.add(found)
  }
  const touched = new Set<any[]>([kb.statements])
  for (const st of gone) {
    for (let i = 0; i < 4; i++) {
      const list = kb.index[i][idOf(clean(kb, st[PARTS[i]]))]
      if (list) touched.add(list)
    }
  }
  for (const list of touched) {
    let kept = 0
    for (let i = 0; i < list.length; i++) if (!gone.has(list[i])) list[kept++] = list[i]
    list.length = kept
  }
  if (wrong !== undefined) throw new Error('Statement to be removed is not on store: ' + wrong)
  return true
}
