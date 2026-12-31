/**
 * Lists that are written as `rdf:first` and `rdf:rest`, as rdflib.js turns them into collections.
 *
 * A list in a list keeps its elements. In rdflib.js they are lost if the outer list comes first.
 * And a list of any length works: rdflib.js calls itself once for each element.
 */
import Collection from './collection'
import Namespace from './namespace'
import { substituteInDoc, substituteNillsInDoc } from './lists-rdflib'
import type Store from './store'

export { substituteInDoc, substituteNillsInDoc }

const RDF = Namespace('http://www.w3.org/1999/02/22-rdf-syntax-ns#')

export function convertFirstRestNil (store: Store, doc: any): void {
  substituteNillsInDoc(store, doc) // lone ones only
  const [first, rest, nil] = [RDF('first'), RDF('rest'), RDF('nil')] as any[]
  const found = (s: any, p: any, o: any): any[] => store.statementsMatching(s, p, o, doc)
  /** The lists so far that have a blank node as an element, which can turn out to be a list. */
  const holders = new Map<string, any[]>()

  for (const tail of found(null, rest, nil)) {
    let node = tail.subject
    if (node.termType !== 'BlankNode') {
      throw new Error(`Bad list element node ${node} type: ${node.termType} `)
    }
    const elements: any[] = []
    const trash: any[] = []
    while (true) {
      const rests = found(node, rest, null)
      if (rests.length !== 1) throw new Error(`Bad list structure: no rest at ${node}`)
      const firsts = found(node, first, null)
      if (firsts.length !== 1) throw new Error(`Bad list structure: rest but ${firsts.length} firsts at ${node}`)
      elements.push(firsts[0].object)
      trash.push(rests[0], firsts[0])
      const before = found(null, rest, node)
      if (before.length === 0) break // The head of the list.
      if (before.length !== 1) throw new Error(`Bad list structure: ${before.length} pres at ${node}`)
      node = before[0].subject
      if (node.termType !== 'BlankNode') throw new Error(`Bad list element node ${node} type: ${node.termType} `)
      if (trash.length > 2 * store.length) throw new Error(`Bad list structure: a ring at ${node}`)
    }
    const list: any = new Collection(elements.reverse())
    for (const element of list.elements) {
      if (element.termType === 'BlankNode') holders.set(element.value, (holders.get(element.value) || []).concat(list))
    }
    store.remove(trash)
    substituteInDoc(store, list, node, doc)
    for (const { elements } of holders.get(node.value) || []) {
      for (let i = 0; i < elements.length; i++) if (elements[i].equals(node)) elements[i] = list
    }
  }
}
